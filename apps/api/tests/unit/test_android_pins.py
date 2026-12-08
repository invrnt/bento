"""The Android pins (pyproject `android` extra, requirements-android.txt) must match uv.lock.

Android (Chaquopy) cannot resolve against uv.lock, so its versions are repeated by hand in two places. These tests
fail when a pin drifts from the locked version; deliberate deviations are marked `# DEVIATION (uv.lock X)` in
requirements-android.txt by python-wheels/generate_requirements.py.
"""

from __future__ import annotations

import re
import tomllib
from pathlib import Path

import pytest

API_DIR = Path(__file__).resolve().parents[2]
PYPROJECT = API_DIR / "pyproject.toml"
UV_LOCK = API_DIR / "uv.lock"
REQUIREMENTS_ANDROID = API_DIR.parent / "android" / "python-wheels" / "requirements-android.txt"

_PIN = re.compile(r"^\s*(?P<name>[A-Za-z0-9._-]+)\s*==\s*(?P<version>[^\s;#]+)\s*(?:;\s*(?P<marker>[^#]+))?")
_DEVIATION = re.compile(r"#\s*DEVIATION \(uv\.lock (?P<locked>[^)\s]+)\)")


def _normalize(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def _locked_versions() -> dict[str, set[str]]:
    lock = tomllib.loads(UV_LOCK.read_text(encoding="utf-8"))
    versions: dict[str, set[str]] = {}
    for package in lock["package"]:
        versions.setdefault(_normalize(package["name"]), set()).add(package["version"])
    return versions


def _pyproject_android_pins() -> dict[str, str]:
    project = tomllib.loads(PYPROJECT.read_text(encoding="utf-8"))["project"]
    pins: dict[str, str] = {}
    for requirement in project["optional-dependencies"]["android"]:
        match = _PIN.match(requirement)
        assert match, f"pyproject.toml android extra: {requirement!r} is not an exact `name==version` pin"
        pins[_normalize(match["name"])] = match["version"]
    # Android-only exact pins in the base list (uv cannot fork a base requirement from an extra), e.g. cryptography.
    for requirement in project["dependencies"]:
        match = _PIN.match(requirement)
        if match and match["marker"] and "sys_platform == 'android'" in match["marker"]:
            pins[_normalize(match["name"])] = match["version"]
    return pins


def _requirements_android() -> list[tuple[str, str, str | None]]:
    entries = []
    for line in REQUIREMENTS_ANDROID.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        match = _PIN.match(line)
        assert match, f"requirements-android.txt: {line!r} is not an exact `name==version` pin"
        deviation = _DEVIATION.search(line)
        entries.append((_normalize(match["name"]), match["version"], deviation["locked"] if deviation else None))
    return entries


def test_pyproject_android_pins_match_uv_lock() -> None:
    locked = _locked_versions()
    drift = [
        f"{name}=={version} (uv.lock has {', '.join(sorted(locked.get(name, ()))) or 'no such package'})"
        for name, version in sorted(_pyproject_android_pins().items())
        if version not in locked.get(name, set())
    ]
    assert not drift, (
        "apps/api/pyproject.toml Android pins differ from apps/api/uv.lock; set them to the locked versions:\n  "
        + "\n  ".join(drift)
    )


@pytest.mark.skipif(not REQUIREMENTS_ANDROID.exists(), reason="Android sources not in this checkout")
def test_requirements_android_matches_uv_lock() -> None:
    locked = _locked_versions()
    drift = []
    for name, version, deviation in _requirements_android():
        versions = locked.get(name, set())
        if deviation is None and version not in versions:
            drift.append(f"{name}=={version} (uv.lock has {', '.join(sorted(versions)) or 'no such package'})")
        elif deviation is not None and deviation not in versions:
            drift.append(f"{name}: DEVIATION note says uv.lock {deviation}, uv.lock has {', '.join(sorted(versions))}")
    assert not drift, (
        "apps/android/python-wheels/requirements-android.txt is out of date with apps/api/uv.lock; regenerate it "
        "with python-wheels/generate_requirements.py:\n  " + "\n  ".join(drift)
    )


@pytest.mark.skipif(not REQUIREMENTS_ANDROID.exists(), reason="Android sources not in this checkout")
def test_requirements_android_carries_every_pyproject_pin() -> None:
    requirements = {name: (version, deviation) for name, version, deviation in _requirements_android()}
    drift = [
        f"{name}: pyproject pins {version}, requirements-android.txt has {requirements[name][0]}"
        if name in requirements
        else f"{name}=={version}: missing from requirements-android.txt"
        for name, version in sorted(_pyproject_android_pins().items())
        if name not in requirements or (requirements[name][0] != version and requirements[name][1] is None)
    ]
    assert not drift, (
        "apps/android/python-wheels/requirements-android.txt disagrees with the pyproject.toml Android pins; "
        "regenerate it with python-wheels/generate_requirements.py:\n  " + "\n  ".join(drift)
    )
