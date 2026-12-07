from __future__ import annotations

import sys
from pathlib import Path

import pytest

from bento.adapters.device_zone import SystemTimeZone

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="TZ and /etc/localtime are POSIX; Windows reads as unknown"
)


def _link(tmp_path: Path, target: str) -> Path:
    link = tmp_path / "localtime"
    link.symlink_to(target)
    return link


def test_tz_env_wins(tmp_path: Path) -> None:
    zone = SystemTimeZone(
        environ={"TZ": "America/Bogota"}, localtime=_link(tmp_path, "/usr/share/zoneinfo/Europe/Madrid")
    )
    assert zone.current_zone() == "America/Bogota"


def test_tz_env_accepts_colon_and_zoneinfo_paths(tmp_path: Path) -> None:
    missing = tmp_path / "none"
    assert SystemTimeZone(environ={"TZ": ":Europe/Madrid"}, localtime=missing).current_zone() == "Europe/Madrid"
    assert (
        SystemTimeZone(environ={"TZ": "/usr/share/zoneinfo/Asia/Tokyo"}, localtime=missing).current_zone()
        == "Asia/Tokyo"
    )


def test_invalid_tz_falls_back_to_localtime_symlink(tmp_path: Path) -> None:
    link = _link(tmp_path, "/usr/share/zoneinfo/posix/America/Santiago")
    assert SystemTimeZone(environ={"TZ": "Mars/Olympus"}, localtime=link).current_zone() == "America/Santiago"


def test_unknown_when_nothing_is_usable(tmp_path: Path) -> None:
    plain = tmp_path / "localtime"
    plain.write_bytes(b"TZif")
    assert SystemTimeZone(environ={}, localtime=plain).current_zone() is None
    assert SystemTimeZone(environ={"TZ": ""}, localtime=tmp_path / "missing").current_zone() is None
    other = tmp_path / "other"
    other.mkdir()
    assert SystemTimeZone(environ={}, localtime=_link(other, "/somewhere/else")).current_zone() is None
