"""On-demand installer and status manager for optional desktop/CLI runtime addons (`ocr`, `llama-server`).

Base Bento packages ship slim (without RapidOCR/OpenCV or llama-server). When a user enables OCR or
Smart Search, this module downloads the platform-matched addon archive, verifies its SHA-256 digest
against an explicit digest or the release `SHA256SUMS` (mandatory: no published checksum means no install),
safely extracts it into `<data_dir>/runtimes/<addon_id>/`, and marks it executable.
"""

from __future__ import annotations

import asyncio
import hashlib
import importlib.util
import json
import logging
import os
import platform
import shutil
import stat
import sys
import tarfile
import tempfile
import zipfile
from dataclasses import dataclass, replace
from datetime import UTC, datetime
from pathlib import Path
from typing import TYPE_CHECKING, Literal

if TYPE_CHECKING:
    import httpx

LOGGER = logging.getLogger("bento.runtime.addons")

AddonId = Literal["ocr", "llama-server"]
AddonState = Literal["not_installed", "downloading", "verifying", "ready", "error"]

VALID_ADDONS: frozenset[str] = frozenset({"ocr", "llama-server"})
ADDONS_BASE_URL_ENV = "BENTO_ADDONS_BASE_URL"
DEFAULT_RELEASE_BASE_URL = "https://github.com/invrnt/bento/releases/latest/download"
_CHUNK_BYTES = 256 * 1024
MAX_ADDON_ARCHIVE_BYTES = 1024 * 1024 * 1024  # 1 GiB: refuse anything larger to avoid filling the disk
_MAX_SHA256SUMS_BYTES = 1024 * 1024


class AddonChecksumUnavailableError(RuntimeError):
    """No SHA-256 digest could be obtained for an addon archive; installing it unverified is refused."""


def _normalize_sha256(value: str) -> str | None:
    digest = value.strip().lower()
    if len(digest) == 64 and all(c in "0123456789abcdef" for c in digest):
        return digest
    return None


@dataclass(frozen=True, slots=True)
class AddonStatus:
    id: str
    installed: bool
    state: AddonState
    source: str  # "none" | "builtin" | "bundled" | "downloaded"
    bytes_done: int = 0
    bytes_total: int = 0
    error: str | None = None
    executable: str | None = None

    def as_dict(self) -> dict[str, object]:
        return {
            "id": self.id,
            "installed": self.installed,
            "state": self.state,
            "source": self.source,
            "bytes_done": self.bytes_done,
            "bytes_total": self.bytes_total,
            "error": self.error,
        }


def host_platform_id() -> tuple[str, str]:
    system = {"linux": "linux", "darwin": "darwin", "win32": "win32"}.get(sys.platform, sys.platform)
    machine = platform.machine().lower()
    arch = {"x86_64": "x64", "amd64": "x64", "aarch64": "arm64", "arm64": "arm64"}.get(machine, machine)
    return system, arch


def addon_executable_name(addon_id: str, *, windows: bool | None = None) -> str:
    is_win = (sys.platform == "win32") if windows is None else windows
    base = "bento-ocr" if addon_id == "ocr" else "llama-server"
    return f"{base}.exe" if is_win else base


def addon_archive_name(addon_id: str, *, system: str | None = None, arch: str | None = None) -> str:
    os_name, arch_name = host_platform_id()
    os_name = system or os_name
    arch_name = arch or arch_name
    ext = "zip" if os_name == "win32" else "tar.gz"
    prefix = "bento-ocr" if addon_id == "ocr" else "bento-llama-server"
    return f"{prefix}-{os_name}-{arch_name}.{ext}"


def addon_runtime_dir(data_dir: Path, addon_id: str) -> Path:
    return data_dir.expanduser().resolve() / "runtimes" / addon_id


def downloaded_addon_binary(data_dir: Path, addon_id: str, *, windows: bool | None = None) -> Path | None:
    candidate = addon_runtime_dir(data_dir, addon_id) / addon_executable_name(addon_id, windows=windows)
    if candidate.is_file() and (os.access(candidate, os.X_OK) or sys.platform == "win32"):
        return candidate
    return None


def resolve_ocr_binary(
    data_dir: Path | None = None, *, environ: dict[str, str] | os._Environ[str] | None = None
) -> Path | None:
    env = os.environ if environ is None else environ
    override = env.get("BENTO_OCR_BINARY_PATH", "").strip()
    if override:
        path = Path(override).expanduser()
        if path.is_file() and (os.access(path, os.X_OK) or sys.platform == "win32"):
            return path
    if data_dir is not None:
        found = downloaded_addon_binary(data_dir, "ocr")
        if found is not None:
            return found
    return None


def _in_process_rapidocr_available() -> bool:
    try:
        return importlib.util.find_spec("rapidocr") is not None
    except Exception:  # noqa: BLE001 - availability probe: any import-machinery failure means unavailable
        return False


def _parse_sha256sums(text: str) -> dict[str, str]:
    result: dict[str, str] = {}
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 1)
        if len(parts) != 2:
            continue
        digest, name = _normalize_sha256(parts[0]), parts[1].strip().lstrip("*")
        if digest is not None:
            result[name] = digest
    return result


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _safe_extract_tar(archive: Path, target_dir: Path) -> None:
    target_resolved = target_dir.resolve()
    with tarfile.open(archive, "r:*") as handle:
        for member in handle.getmembers():
            member_path = Path(member.name)
            if member_path.is_absolute() or ".." in member_path.parts:
                raise ValueError(f"Unsafe archive path: {member.name}")
            if member.issym() or member.islnk():
                link_target = (target_resolved / member_path.parent / member.linkname).resolve()
                if not link_target.is_relative_to(target_resolved):
                    raise ValueError(f"Unsafe archive symlink: {member.name}")
            destination = (target_resolved / member_path).resolve()
            if destination != target_resolved and not destination.is_relative_to(target_resolved):
                raise ValueError(f"Unsafe archive destination: {member.name}")
        handle.extractall(target_resolved, filter="data")


def _safe_extract_zip(archive: Path, target_dir: Path) -> None:
    target_resolved = target_dir.resolve()
    with zipfile.ZipFile(archive, "r") as handle:
        for info in handle.infolist():
            member_path = Path(info.filename)
            if member_path.is_absolute() or ".." in member_path.parts:
                raise ValueError(f"Unsafe zip path: {info.filename}")
            destination = (target_resolved / member_path).resolve()
            if destination != target_resolved and not destination.is_relative_to(target_resolved):
                raise ValueError(f"Unsafe zip destination: {info.filename}")
        handle.extractall(target_resolved)  # noqa: S202  every member path validated above


def _locate_extracted_root(staging_dir: Path, executable_name: str) -> Path:
    direct = staging_dir / executable_name
    if direct.is_file():
        return staging_dir
    matches = [p for p in staging_dir.rglob(executable_name) if p.is_file()]
    if not matches:
        raise RuntimeError(f"Downloaded addon archive does not contain {executable_name}")
    # Prefer shallowest match.
    matches.sort(key=lambda p: len(p.parts))
    return matches[0].parent


class RuntimeAddonManager:
    """Manages status, background downloads, verification, and removal of optional runtime addons."""

    def __init__(
        self,
        data_dir: Path,
        *,
        base_url: str | None = None,
        app_version: str | None = None,
        bundled_llama_path: Path | None = None,
        max_archive_bytes: int = MAX_ADDON_ARCHIVE_BYTES,
    ) -> None:
        self._data_dir = data_dir.expanduser().resolve()
        self._base_url = (
            base_url or os.environ.get(ADDONS_BASE_URL_ENV, "").strip() or DEFAULT_RELEASE_BASE_URL
        ).rstrip("/")
        self._app_version = app_version or "0.1.0"
        self._bundled_llama_path = bundled_llama_path
        self._max_archive_bytes = max_archive_bytes
        self._live: dict[str, AddonStatus] = {}
        self._tasks: dict[str, asyncio.Task[AddonStatus]] = {}

    def status(self, addon_id: str) -> AddonStatus:
        if addon_id not in VALID_ADDONS:
            raise ValueError(f"Unknown addon: {addon_id}")
        live = self._live.get(addon_id)
        if live is not None and live.state in ("downloading", "verifying"):
            return live
        resolved = self._detect_installed(addon_id)
        if resolved is not None:
            return resolved
        if live is not None and live.state == "error":
            return live
        return AddonStatus(id=addon_id, installed=False, state="not_installed", source="none")

    def list_statuses(self) -> list[AddonStatus]:
        return [self.status("ocr"), self.status("llama-server")]

    def start_install(self, addon_id: str, *, expected_sha256: str | None = None) -> AddonStatus:
        current = self.status(addon_id)
        if current.installed:
            return current
        existing = self._tasks.get(addon_id)
        if existing is not None and not existing.done():
            return current
        initial = AddonStatus(id=addon_id, installed=False, state="downloading", source="none")
        self._live[addon_id] = initial
        self._tasks[addon_id] = asyncio.create_task(self.install(addon_id, expected_sha256=expected_sha256))
        return initial

    async def install(self, addon_id: str, *, expected_sha256: str | None = None) -> AddonStatus:
        if addon_id not in VALID_ADDONS:
            raise ValueError(f"Unknown addon: {addon_id}")
        detected = self._detect_installed(addon_id)
        if detected is not None:
            self._live[addon_id] = detected
            return detected

        archive_name = addon_archive_name(addon_id)
        archive_url = f"{self._base_url}/{archive_name}"
        sums_url = f"{self._base_url}/SHA256SUMS"
        runtimes_root = self._data_dir / "runtimes"
        runtimes_root.mkdir(parents=True, exist_ok=True)
        self._live[addon_id] = AddonStatus(id=addon_id, installed=False, state="downloading", source="none")

        tmp_root = Path(tempfile.mkdtemp(prefix=f".tmp-{addon_id}-", dir=runtimes_root))
        try:
            archive_path = tmp_root / archive_name
            digest_expected: str | None = None
            if expected_sha256:
                digest_expected = _normalize_sha256(expected_sha256)
                if digest_expected is None:
                    raise ValueError("Invalid expected SHA-256 digest")
            headers = {"User-Agent": f"bento/{self._app_version}"}
            import httpx

            async with httpx.AsyncClient(follow_redirects=True, timeout=httpx.Timeout(30.0, read=120.0)) as client:
                if digest_expected is None:
                    digest_expected = await self._fetch_published_digest(client, sums_url, archive_name, headers)

                async with client.stream("GET", archive_url, headers=headers) as response:
                    if response.status_code != 200:
                        raise RuntimeError(f"Download failed with HTTP {response.status_code}")
                    try:
                        total = int(response.headers.get("content-length", "0") or "0")
                    except ValueError:
                        total = 0
                    if total > self._max_archive_bytes:
                        raise RuntimeError(
                            f"Addon archive is too large ({total} bytes; limit {self._max_archive_bytes})"
                        )
                    done = 0
                    self._live[addon_id] = AddonStatus(
                        id=addon_id,
                        installed=False,
                        state="downloading",
                        source="none",
                        bytes_done=0,
                        bytes_total=total,
                    )
                    with archive_path.open("wb") as handle:
                        async for chunk in response.aiter_bytes(_CHUNK_BYTES):
                            done += len(chunk)
                            if done > self._max_archive_bytes:
                                raise RuntimeError(
                                    f"Addon archive exceeds the size limit of {self._max_archive_bytes} bytes"
                                )
                            handle.write(chunk)
                            self._live[addon_id] = replace(
                                self._live[addon_id], bytes_done=done, bytes_total=max(total, done)
                            )

            self._live[addon_id] = replace(self._live[addon_id], state="verifying")
            actual_sha256 = await asyncio.to_thread(_sha256_file, archive_path)
            if actual_sha256.lower() != digest_expected:
                raise RuntimeError("Downloaded addon failed SHA-256 verification")

            extract_dir = tmp_root / "extract"
            extract_dir.mkdir()
            if archive_name.endswith(".zip"):
                await asyncio.to_thread(_safe_extract_zip, archive_path, extract_dir)
            else:
                await asyncio.to_thread(_safe_extract_tar, archive_path, extract_dir)

            exec_name = addon_executable_name(addon_id)
            source_root = _locate_extracted_root(extract_dir, exec_name)
            exec_file = source_root / exec_name
            if sys.platform != "win32":
                exec_file.chmod(exec_file.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

            meta = {
                "id": addon_id,
                "archive": archive_name,
                "sha256": actual_sha256,
                "installed_at": datetime.now(UTC).isoformat(),
            }
            (source_root / "addon.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")

            target_dir = addon_runtime_dir(self._data_dir, addon_id)
            backup_dir = runtimes_root / f".old-{addon_id}"
            if backup_dir.exists():
                shutil.rmtree(backup_dir, ignore_errors=True)
            if target_dir.exists():
                target_dir.rename(backup_dir)
            shutil.move(str(source_root), str(target_dir))
            if backup_dir.exists():
                shutil.rmtree(backup_dir, ignore_errors=True)

            ready = AddonStatus(
                id=addon_id,
                installed=True,
                state="ready",
                source="downloaded",
                bytes_done=self._live[addon_id].bytes_done,
                bytes_total=self._live[addon_id].bytes_total,
                executable=str(target_dir / exec_name),
            )
            self._live[addon_id] = ready
            LOGGER.info("Installed optional runtime addon %s (%s)", addon_id, archive_name)
            return ready
        except Exception as exc:  # noqa: BLE001 - report clean error state to UI
            LOGGER.warning("Addon install failed for %s: %s", addon_id, exc)
            failed = AddonStatus(
                id=addon_id,
                installed=False,
                state="error",
                source="none",
                bytes_done=self._live.get(addon_id, AddonStatus(addon_id, False, "error", "none")).bytes_done,
                bytes_total=self._live.get(addon_id, AddonStatus(addon_id, False, "error", "none")).bytes_total,
                error=str(exc)[:240],
            )
            self._live[addon_id] = failed
            return failed
        finally:
            shutil.rmtree(tmp_root, ignore_errors=True)

    async def _fetch_published_digest(
        self, client: httpx.AsyncClient, sums_url: str, archive_name: str, headers: dict[str, str]
    ) -> str:
        """Return the archive digest from the release `SHA256SUMS`, or raise before anything is downloaded."""
        refusal = f"No SHA-256 checksum published for {archive_name}; refusing to install"
        try:
            sums_resp = await client.get(sums_url, headers=headers)
        except Exception as exc:
            LOGGER.warning("Could not fetch SHA256SUMS for %s: %s", archive_name, type(exc).__name__)
            raise AddonChecksumUnavailableError(refusal) from exc
        if sums_resp.status_code != 200:
            LOGGER.warning("SHA256SUMS for %s returned HTTP %s", archive_name, sums_resp.status_code)
            raise AddonChecksumUnavailableError(refusal)
        body = sums_resp.content[:_MAX_SHA256SUMS_BYTES].decode("utf-8", errors="replace")
        digest = _parse_sha256sums(body).get(archive_name)
        if digest is None:
            LOGGER.warning("SHA256SUMS has no entry for %s", archive_name)
            raise AddonChecksumUnavailableError(refusal)
        return digest

    def remove(self, addon_id: str) -> AddonStatus:
        if addon_id not in VALID_ADDONS:
            raise ValueError(f"Unknown addon: {addon_id}")
        target_dir = addon_runtime_dir(self._data_dir, addon_id)
        if target_dir.exists():
            shutil.rmtree(target_dir, ignore_errors=True)
        self._live.pop(addon_id, None)
        return self.status(addon_id)

    def _detect_installed(self, addon_id: str) -> AddonStatus | None:
        if addon_id == "ocr":
            if _in_process_rapidocr_available():
                return AddonStatus(id="ocr", installed=True, state="ready", source="builtin")
            binary = resolve_ocr_binary(self._data_dir)
            if binary is not None:
                return AddonStatus(id="ocr", installed=True, state="ready", source="downloaded", executable=str(binary))
            return None
        if addon_id == "llama-server":
            if self._bundled_llama_path is not None and self._bundled_llama_path.is_file():
                return AddonStatus(
                    id="llama-server",
                    installed=True,
                    state="ready",
                    source="bundled",
                    executable=str(self._bundled_llama_path),
                )
            downloaded = downloaded_addon_binary(self._data_dir, "llama-server")
            if downloaded is not None:
                return AddonStatus(
                    id="llama-server",
                    installed=True,
                    state="ready",
                    source="downloaded",
                    executable=str(downloaded),
                )
            from bento.adapters.runtime.llama_server_process import resolve_llama_server_binary

            found = resolve_llama_server_binary(data_dir=self._data_dir)
            if found is not None:
                return AddonStatus(
                    id="llama-server",
                    installed=True,
                    state="ready",
                    source="bundled",
                    executable=str(found),
                )
            return None
        return None
