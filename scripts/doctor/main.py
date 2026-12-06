from __future__ import annotations

import base64
import binascii
import os
import shutil
import sqlite3
import subprocess
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path

from dotenv import dotenv_values
from pydantic import ValidationError

from bento.adapters.security.key_store import WRAPPING_KEY_ENV, WRAPPING_KEY_FILE
from bento.domain.settings_registry import SETTINGS_BY_KEY, SETTINGS_REGISTRY
from bento.infrastructure.settings import Settings, load_effective_settings

REQUIRED_DATA_DIRS = ("db", "cache", "uploads", "models", "journal", "config")


@dataclass(frozen=True, slots=True)
class Check:
    detail: str
    name: str
    status: str


def main() -> None:
    root = Path(__file__).resolve().parents[2]
    try:
        settings = _load_settings(root)
    except ValidationError as exc:
        detail = _validation_detail(exc)
        print(f"[FAIL] settings registry: {detail}")
        raise SystemExit("Doctor failed: settings registry") from None

    data_dir = _resolve_path(root, settings.data_dir)
    checks = [
        _check_settings_registry(settings),
        _check_data_dirs(data_dir),
        _check_writable(data_dir),
        _check_db_migrated(data_dir),
        _check_docker_compose(root, settings),
        _check_ffmpeg(),
        _check_git_lfs(root),
        _check_model(root, data_dir, settings),
        _check_storage_mode(settings),
        _check_telegram(settings),
        _check_key_store(data_dir, _wrapping_key_environment(root)),
    ]

    failures = [check for check in checks if check.status == "fail"]
    for check in checks:
        print(f"[{check.status.upper()}] {check.name}: {check.detail}")
    if failures:
        names = ", ".join(check.name for check in failures)
        raise SystemExit(f"Doctor failed: {names}")
    print(f"Doctor passed: STORAGE_BACKEND={settings.storage_backend}.")


def _load_settings(root: Path, environ: Mapping[str, str] | None = None) -> Settings:
    values: dict[str, str] = {}
    for filename in (".env.example", ".env"):
        path = root / filename
        if path.is_file():
            layer = {key: value for key, value in dotenv_values(path).items() if value is not None}
            _overlay_registered(values, layer)
    process_environment = environ if environ is not None else os.environ
    _overlay_registered(values, process_environment)

    runtime_mode = values.get("BENTO_RUNTIME_MODE", "headless")
    bootstrap: dict[str, str] = {"runtime_mode": runtime_mode}
    for alias, key in (("DATA_DIR", "data_dir"), ("HOST", "host"), ("API_PORT", "api_port"), ("WEB_PORT", "web_port")):
        if alias in values:
            bootstrap[key] = values[alias]
    return load_effective_settings(Settings(_env_file=None, **bootstrap), environ=values)


def _wrapping_key_environment(root: Path, environ: Mapping[str, str] | None = None) -> dict[str, str]:
    values: dict[str, str] = {}
    path = root / ".env"
    if path.is_file():
        value = dotenv_values(path).get(WRAPPING_KEY_ENV)
        if value:
            values[WRAPPING_KEY_ENV] = value
    process_environment = environ if environ is not None else os.environ
    if process_environment.get(WRAPPING_KEY_ENV):
        values[WRAPPING_KEY_ENV] = process_environment[WRAPPING_KEY_ENV]
    return values


def _overlay_registered(target: dict[str, str], layer: Mapping[str, str]) -> None:
    for definition in SETTINGS_REGISTRY:
        present = [alias for alias in definition.env_aliases if alias in layer]
        if not present:
            continue
        for alias in definition.env_aliases:
            target.pop(alias, None)
        target.update({alias: layer[alias] for alias in present})


def _validation_detail(exc: ValidationError) -> str:
    fields = sorted({str(error["loc"][-1]) for error in exc.errors(include_input=False) if error["loc"]})
    return f"invalid fields: {', '.join(fields)}" if fields else "configuration is invalid"


def _check_settings_registry(settings: Settings) -> Check:
    snapshot = settings.effective_snapshot
    if snapshot is None or set(snapshot.values) != set(SETTINGS_BY_KEY):
        return Check(
            name="settings registry", status="fail", detail="effective settings do not match the canonical registry"
        )
    return Check(
        name="settings registry",
        status="pass",
        detail=f"loaded {len(SETTINGS_REGISTRY)} canonical definitions for {settings.runtime_mode} mode",
    )


def _check_data_dirs(data_dir: Path) -> Check:
    missing = [name for name in REQUIRED_DATA_DIRS if not (data_dir / name).is_dir()]
    if missing:
        return Check(name="data directories", status="fail", detail=f"missing {', '.join(missing)}; run make setup")
    return Check(name="data directories", status="pass", detail=str(data_dir))


def _check_writable(data_dir: Path) -> Check:
    try:
        for child in REQUIRED_DATA_DIRS:
            probe = data_dir / child / ".doctor-write-test"
            probe.write_text("ok", encoding="utf-8")
            probe.unlink()
    except OSError as exc:
        return Check(name="writable volumes", status="fail", detail=str(exc))
    return Check(name="writable volumes", status="pass", detail="all data directories are writable")


def _check_db_migrated(data_dir: Path) -> Check:
    db_path = data_dir / "db" / "bento.sqlite3"
    if not db_path.is_file():
        return Check(name="database migration", status="fail", detail="missing data/db/bento.sqlite3; run make setup")
    try:
        with sqlite3.connect(db_path) as connection:
            version = connection.execute("select version_num from alembic_version").fetchone()
    except sqlite3.Error as exc:
        return Check(name="database migration", status="fail", detail=f"cannot read alembic_version: {exc}")
    if not version:
        return Check(name="database migration", status="fail", detail="alembic_version is empty")
    return Check(name="database migration", status="pass", detail=f"current revision {version[0]}")


def _check_docker_compose(root: Path, settings: Settings) -> Check:
    docker = shutil.which("docker")
    if docker is None:
        return Check(name="docker compose", status="warn", detail="docker CLI not found; Compose smoke cannot run here")
    result = subprocess.run(
        [docker, "compose", "config", "--quiet"],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip() or "docker compose config failed"
        return Check(name="docker compose", status="warn", detail=_redact_secrets(detail, settings))
    return Check(name="docker compose", status="pass", detail="compose file is valid")


def _check_ffmpeg() -> Check:
    if shutil.which("ffmpeg") is None:
        return Check(name="ffmpeg", status="warn", detail="ffmpeg not found; video thumbnails will be unavailable")
    return Check(name="ffmpeg", status="pass", detail="ffmpeg is available")


def _check_git_lfs(root: Path) -> Check:
    """Android screenshot goldens live in Git LFS; without it they are pointer files and Roborazzi fails."""
    if shutil.which("git-lfs") is None:
        return Check(name="git-lfs", status="warn", detail="git-lfs not found; Android screenshot tests need it")
    sample = next((root / "apps" / "android").glob("**/screenshots/**/*.png"), None)
    if sample is not None and sample.read_bytes()[:40].startswith(b"version https://git-lfs"):
        return Check(name="git-lfs", status="warn", detail="screenshot goldens are LFS pointers; run `git lfs pull`")
    return Check(name="git-lfs", status="pass", detail="git-lfs is available")


def _check_model(root: Path, data_dir: Path, settings: Settings) -> Check:
    """Smart search (`embeddings_provider`: `disabled | managed | custom | mock`)."""
    provider = settings.embeddings_provider
    if provider == "disabled":
        return Check(name="embedding model", status="pass", detail="embeddings disabled")
    if provider == "mock":
        return Check(name="embedding model", status="pass", detail="mock embeddings (no model file)")
    if provider == "custom":
        configured = settings.custom_model_path.strip()
        if not configured:
            return Check(name="embedding model", status="fail", detail="custom provider without custom_model_path")
        model_path = _resolve_model_path(root, data_dir, configured)
        if not model_path.is_file():
            return Check(name="embedding model", status="fail", detail=f"custom model missing at {model_path}")
        return _check_llama_server(settings, "custom model is present")
    if provider == "managed":
        installed = _managed_model_installed(data_dir, settings)
        if installed is None:
            return Check(name="embedding model", status="warn", detail="the packaged model manifest is unavailable")
        if not installed:
            return Check(
                name="embedding model",
                status="warn",
                detail="smart search model not downloaded yet (Settings > Smart search)",
            )
        return _check_llama_server(settings, "managed model is installed")
    return Check(name="embedding model", status="fail", detail=f"unknown embeddings provider {provider!r}")


def _managed_model_installed(data_dir: Path, settings: Settings) -> bool | None:
    try:
        from bento.infrastructure.models import model_store, packaged_model_catalog

        catalog = packaged_model_catalog()
        store = model_store(data_dir)
    except Exception:  # noqa: BLE001 - an unreadable model catalog only hides the optional model check
        return None
    chosen = settings.smart_search_model.strip()
    spec = (catalog.get(chosen) if chosen else None) or catalog.default()
    installed = {(item.model_id, item.revision) for item in store.installed()}
    return (spec.model_id, spec.revision) in installed


def _check_llama_server(settings: Settings, present: str) -> Check:
    from bento.adapters.runtime.embedding_setup import configured_server_url
    from bento.adapters.runtime.llama_server_process import resolve_llama_server_binary

    if configured_server_url(settings):
        return Check(name="embedding model", status="pass", detail=f"{present}; using embedding_server_url")
    if resolve_llama_server_binary(settings.llama_server_path.strip() or None) is None:
        return Check(
            name="embedding model",
            status="warn",
            detail=f"{present}, but llama-server was not found (llama_server_path, BENTO_LLAMA_SERVER_PATH or PATH)",
        )
    return Check(name="embedding model", status="pass", detail=f"{present}; llama-server found")


STORAGE_MODES = {
    "local": "local (this device only, no Telegram)",
    "telegram": "telegram (encrypted vault in the user's Telegram account)",
    "fake": "fake (simulated Telegram for development only)",
}


def _check_storage_mode(settings: Settings) -> Check:
    return Check(name="storage mode", status="pass", detail=STORAGE_MODES[settings.storage_backend])


def _check_telegram(settings: Settings) -> Check:
    """Bento's own Telegram application credentials are build configuration, never user input."""
    keys = ("telegram_api_id", "telegram_api_hash")
    missing = [SETTINGS_BY_KEY[key].env_aliases[0] for key in keys if not _configured(settings, key)]
    api_id = settings.telegram_api_id
    if api_id is not None and api_id.strip() and not api_id.strip().isdigit():
        alias = SETTINGS_BY_KEY["telegram_api_id"].env_aliases[0]
        return Check(name="telegram credentials", status="fail", detail=f"{alias} must be a number")
    if settings.storage_backend != "telegram":
        state = "present" if not missing else f"missing {', '.join(missing)}"
        return Check(
            name="telegram credentials",
            status="pass",
            detail=f"not required in {settings.storage_backend} mode ({state})",
        )
    if missing:
        return Check(name="telegram credentials", status="fail", detail=f"missing {', '.join(missing)}")
    return Check(name="telegram credentials", status="pass", detail="build credentials are present")


def _check_key_store(data_dir: Path, environ: Mapping[str, str]) -> Check:
    raw = environ.get(WRAPPING_KEY_ENV, "").strip()
    if raw:
        try:
            valid = len(base64.urlsafe_b64decode(raw + "=" * (-len(raw) % 4))) == 32
        except (ValueError, binascii.Error):
            valid = False
        if not valid:
            return Check(
                name="key store", status="fail", detail=f"{WRAPPING_KEY_ENV} must be a base64url-encoded 32-byte key"
            )
        return Check(name="key store", status="pass", detail=f"wrapping key from {WRAPPING_KEY_ENV}")
    path = data_dir / WRAPPING_KEY_FILE
    if path.is_file():
        return Check(
            name="key store",
            status="warn",
            detail=f"file-based wrapping key at {WRAPPING_KEY_FILE.as_posix()}; protect this folder (protege esta carpeta)",
        )
    return Check(
        name="key store",
        status="warn",
        detail=f"no {WRAPPING_KEY_ENV}; a file-based wrapping key will be created at {WRAPPING_KEY_FILE.as_posix()}",
    )


def _configured(settings: Settings, key: str) -> bool:
    value = getattr(settings, key, None)
    if value is not None and bool(str(value).strip()):
        return True
    if settings.runtime_mode != "desktop" or settings.effective_snapshot is None:
        return False
    effective = settings.effective_snapshot.values.get(key)
    return bool(effective and effective.configured)


def _redact_secrets(detail: str, settings: Settings) -> str:
    redacted = detail
    for definition in SETTINGS_REGISTRY:
        if not definition.secret:
            continue
        value = getattr(settings, definition.key, None)
        if value is not None and str(value):
            redacted = redacted.replace(str(value), "[REDACTED]")
    return redacted


def _resolve_path(root: Path, value: str) -> Path:
    path = Path(value)
    return path if path.is_absolute() else (root / path).resolve()


def _resolve_model_path(root: Path, data_dir: Path, value: str) -> Path:
    path = Path(value)
    if path.is_absolute():
        return path
    if path.parts and path.parts[0] == "data":
        return (root / path).resolve()
    return (data_dir / path).resolve()


if __name__ == "__main__":
    main()
