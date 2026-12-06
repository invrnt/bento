"""The APK ships the backend through `apps/android/core/engine/python-include.txt`: every data file the package
reads at runtime must match it, or the embedded worker dies at startup (a missing `manifest.json` once stopped
phone backup from ever running)."""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[5]
SRC = ROOT / "apps/api/src"
INCLUDE = ROOT / "apps/android/core/engine/python-include.txt"


def _ant_regex(pattern: str) -> re.Pattern[str]:
    out = ""
    i = 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            out += "(?:.*/)?"
            i += 3
        elif pattern.startswith("**", i):
            out += ".*"
            i += 2
        elif pattern[i] == "*":
            out += "[^/]*"
            i += 1
        else:
            out += re.escape(pattern[i])
            i += 1
    return re.compile(out + r"\Z")


def _shipped(relative: str, lines: list[str]) -> bool:
    includes = [_ant_regex(line) for line in lines if not line.startswith("!")]
    excludes = [_ant_regex(line[1:]) for line in lines if line.startswith("!")]
    return any(p.match(relative) for p in includes) and not any(p.match(relative) for p in excludes)


def _patterns() -> list[str]:
    lines = (line.strip() for line in INCLUDE.read_text(encoding="utf-8").splitlines())
    return [line for line in lines if line and not line.startswith("#")]


def test_every_package_data_file_ships_in_the_apk() -> None:
    patterns = _patterns()
    missing = []
    for path in sorted((SRC / "bento").rglob("*")):
        relative = path.relative_to(SRC).as_posix()
        if not path.is_file() or path.suffix in {".py", ".pyc"} or "__pycache__" in relative:
            continue
        if relative.startswith(("bento/interfaces/cli/", "bento/interfaces/ocr_helper/")):
            continue  # desktop only, excluded on purpose
        if not _shipped(relative, patterns):
            missing.append(relative)
    assert missing == [], f"add these to python-include.txt: {missing}"


def test_the_model_manifest_and_modules_ship_but_desktop_only_code_does_not() -> None:
    patterns = _patterns()
    assert _shipped("bento/infrastructure/models/manifest.json", patterns)
    assert _shipped("bento/interfaces/worker/main.py", patterns)
    assert not _shipped("bento/interfaces/cli/main.py", patterns)
    assert not _shipped("bento/interfaces/worker/__pycache__/main.cpython-313.pyc", patterns)


def test_android_background_workers_ask_for_job_kinds_that_exist() -> None:
    """`run_worker_until(kinds=…)` rejects unknown kinds; a typo there made every OCR run fail and retry forever."""
    from bento.domain.jobs import JobType

    workers = (ROOT / "apps/android/core/background/src/main/kotlin/dev/bento/background/Workers.kt").read_text(
        encoding="utf-8"
    )
    kinds = [
        kind for group in re.findall(r"kinds = listOf\(([^)]*)\)", workers) for kind in re.findall(r'"([^"]+)"', group)
    ]
    assert kinds, "no worker kinds found"
    assert [kind for kind in kinds if kind not in {job.value for job in JobType}] == []
