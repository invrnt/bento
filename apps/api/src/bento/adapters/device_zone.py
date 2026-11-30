"""Host time zone for desktop and Docker (`TimeZonePort`). Android uses the bridge adapter instead."""

from __future__ import annotations

import os
from collections.abc import Mapping
from pathlib import Path
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

LOCALTIME = Path("/etc/localtime")
_ZONEINFO_MARKER = "zoneinfo"


class SystemTimeZone:
    """`TZ` env var, then the `/etc/localtime` symlink target under a `zoneinfo` directory, else None.

    Windows (registry) is out of scope: it reads as unknown. Every candidate is validated with `zoneinfo`.
    """

    def __init__(self, *, environ: Mapping[str, str] | None = None, localtime: Path = LOCALTIME) -> None:
        self._environ = os.environ if environ is None else environ
        self._localtime = localtime

    def current_zone(self) -> str | None:
        return _valid(_from_env(self._environ.get("TZ"))) or _valid(_from_symlink(self._localtime))


def _from_env(raw: str | None) -> str | None:
    if raw is None:
        return None
    value = raw.strip().removeprefix(":")
    if not value:
        return None
    if value.startswith("/"):
        return _zone_from_path(value)
    return value


def _from_symlink(path: Path) -> str | None:
    try:
        if not path.is_symlink():
            return None
        target = os.readlink(path)
    except OSError:
        return None
    if not os.path.isabs(target):
        target = os.path.normpath(os.path.join(path.parent, target))
    return _zone_from_path(target)


def _zone_from_path(path: str) -> str | None:
    """`/usr/share/zoneinfo/America/Bogota` -> `America/Bogota` (last `zoneinfo` path segment wins)."""
    parts = Path(path).parts
    for index in range(len(parts) - 1, -1, -1):
        if parts[index] == _ZONEINFO_MARKER:
            rest = parts[index + 1 :]
            # Some distributions keep `posix/` and `right/` copies of the database.
            if rest and rest[0] in {"posix", "right"}:
                rest = rest[1:]
            return "/".join(rest) or None
    return None


def _valid(name: str | None) -> str | None:
    if not name or name.startswith("/") or ".." in name.split("/"):
        return None
    try:
        ZoneInfo(name)
    except (ZoneInfoNotFoundError, ValueError, OSError):
        return None
    return name
