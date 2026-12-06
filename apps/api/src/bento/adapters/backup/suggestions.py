"""Well-known user folders (Pictures, Documents, Desktop, Downloads) that exist on this OS account."""

from __future__ import annotations

import os
import re
import shlex
import sys
from collections.abc import Mapping
from pathlib import Path

from bento.adapters.backup.scanner import is_ignored_name
from bento.domain.backup import BackupSuggestion, BackupSuggestionKind
from bento.domain.media_buckets import classify_folder_sample

SAMPLE_MAX_FILES = 200
SAMPLE_MAX_ENTRIES = 5_000
SAMPLE_EXTENSIONS = frozenset({".jpg", ".jpeg", ".heic", ".heif", ".tif", ".tiff", ".dng", ".png", ".webp", ".avif"})
_EXIF_MAKE = 0x010F
_EXIF_MODEL = 0x0110

_DEFAULT_NAMES = {
    BackupSuggestionKind.PICTURES: "Pictures",
    BackupSuggestionKind.DOCUMENTS: "Documents",
    BackupSuggestionKind.DESKTOP: "Desktop",
    BackupSuggestionKind.DOWNLOADS: "Downloads",
}
_XDG_KEYS = {
    BackupSuggestionKind.PICTURES: "XDG_PICTURES_DIR",
    BackupSuggestionKind.DOCUMENTS: "XDG_DOCUMENTS_DIR",
    BackupSuggestionKind.DESKTOP: "XDG_DESKTOP_DIR",
    BackupSuggestionKind.DOWNLOADS: "XDG_DOWNLOAD_DIR",
}
_XDG_LINE = re.compile(r"^\s*(XDG_[A-Z]+_DIR)\s*=\s*(.+?)\s*$")


class OsBackupSuggestions:
    def __init__(
        self,
        *,
        home: Path | None = None,
        platform: str = sys.platform,
        environ: Mapping[str, str] | None = None,
    ) -> None:
        self._environ = dict(os.environ if environ is None else environ)
        self._platform = platform
        self._home = home or Path(os.path.expanduser("~"))

    def suggestions(self) -> tuple[BackupSuggestion, ...]:
        items: list[BackupSuggestion] = []
        seen: set[Path] = set()
        for kind, candidates in self._candidates().items():
            for candidate in candidates:
                try:
                    resolved = candidate.resolve(strict=True)
                except OSError:
                    continue
                if not resolved.is_dir() or resolved == self._home.resolve() or resolved in seen:
                    continue
                seen.add(resolved)
                camera, sampled = sample_camera_files(resolved)
                items.append(
                    BackupSuggestion(
                        path=str(resolved),
                        label=resolved.name,
                        kind=kind,
                        recommended=classify_folder_sample(camera, sampled),
                    )
                )
                break
        return tuple(items)

    def _candidates(self) -> dict[BackupSuggestionKind, list[Path]]:
        if self._platform == "win32":
            profile = Path(self._environ.get("USERPROFILE") or self._home)
            onedrive = self._environ.get("OneDrive") or self._environ.get("ONEDRIVE")
            result: dict[BackupSuggestionKind, list[Path]] = {}
            for kind, name in _DEFAULT_NAMES.items():
                paths = [profile / name]
                if onedrive and kind != BackupSuggestionKind.DOWNLOADS:
                    paths.append(Path(onedrive) / name)
                result[kind] = paths
            return result
        if self._platform == "darwin":
            return {kind: [self._home / name] for kind, name in _DEFAULT_NAMES.items()}
        xdg = self._xdg_user_dirs()
        return {
            kind: [path for path in (xdg.get(_XDG_KEYS[kind]), self._home / name) if path is not None]
            for kind, name in _DEFAULT_NAMES.items()
        }

    def _xdg_user_dirs(self) -> dict[str, Path]:
        config_home = Path(self._environ.get("XDG_CONFIG_HOME") or self._home / ".config")
        try:
            content = (config_home / "user-dirs.dirs").read_text(encoding="utf-8")
        except OSError:
            return {}
        result: dict[str, Path] = {}
        for line in content.splitlines():
            match = _XDG_LINE.match(line)
            if match is None or line.lstrip().startswith("#"):
                continue
            try:
                value = " ".join(shlex.split(match.group(2)))
            except ValueError:
                continue
            value = value.replace("${HOME}", str(self._home)).replace("$HOME", str(self._home))
            path = Path(value)
            if path.is_absolute():
                result[match.group(1)] = path
        return result


def sample_camera_files(
    root: Path, *, max_files: int = SAMPLE_MAX_FILES, max_entries: int = SAMPLE_MAX_ENTRIES
) -> tuple[int, int]:
    """(images with camera EXIF `Make`/`Model`, images sampled): a bounded breadth-first walk over at most
    `max_files` images and `max_entries` directory entries; symlinks and hidden/temp names are skipped."""
    camera = sampled = visited = 0
    queue = [root]
    while queue and sampled < max_files and visited < max_entries:
        directory = queue.pop(0)
        try:
            with os.scandir(directory) as entries:
                children = sorted(entries, key=lambda entry: entry.name)
        except OSError:
            continue
        for entry in children:
            visited += 1
            if visited > max_entries or sampled >= max_files:
                break
            if is_ignored_name(entry.name):
                continue
            try:
                if entry.is_symlink():
                    continue
                if entry.is_dir(follow_symlinks=False):
                    queue.append(Path(entry.path))
                    continue
                if not entry.is_file(follow_symlinks=False):
                    continue
            except OSError:
                continue
            if Path(entry.name).suffix.lower() not in SAMPLE_EXTENSIONS:
                continue
            sampled += 1
            camera += int(_has_camera_exif(Path(entry.path)))
    return camera, sampled


def _has_camera_exif(path: Path) -> bool:
    try:
        from PIL import Image

        with Image.open(path) as image:
            exif = image.getexif()
            return bool(str(exif.get(_EXIF_MAKE) or "").strip() or str(exif.get(_EXIF_MODEL) or "").strip())
    except Exception:  # noqa: BLE001 - unreadable/unsupported images count as non-camera
        return False
