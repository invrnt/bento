"""Real apps on the fake Telegram cloud, for tests that run against both targets (Python and the Rust engine).

Each app is wired by its own composition root over its data directory and a shared fake cloud directory, signs in
over HTTP (`BENTO_FAKE_TELEGRAM_MANUAL_LOGIN=1`) and creates or joins the vault through the API. Assertions use what
both targets expose: HTTP responses, the database and cache files, the key store and the fake cloud on disk.

- `peer_client` serves a second app at the same time: Python keeps one Telegram runtime per process, so in Python mode
  it runs the Python launcher in a subprocess (`api --ephemeral`); in rust mode it is one more `bento-sidecar`.
- `run_jobs_until` runs the data directory's background jobs: the Python job dispatcher over the app's own storage
  pipeline in Python mode, a `bento-sidecar worker` process in rust mode.
"""

from __future__ import annotations

import asyncio
import contextlib
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest
from tests import rust_target
from tests.integration.db.support import migrated_session_factory

from bento.adapters.fake_telegram import FAKE_LOGIN_CODE, FakeTelegramCloud
from bento.domain.storage import BlobKind, BlobRef, StorageBackend
from bento.infrastructure.mtproto import wiring
from bento.infrastructure.runtime import reset_telegram_runtime
from bento.infrastructure.services import reset_services
from bento.infrastructure.settings import Settings
from bento.infrastructure.storage_pipeline import StoragePipelineComponents, build_storage_pipeline
from bento.ports.key_store import DEVICE_IDENTITY, VAULT_KEYRING

PHONE = "+57 300 000 0001"
WEB_BASE_URL = "http://127.0.0.1"
WEB_HEADERS = {"X-Bento-Client": "web"}


def use_fake_login(monkeypatch: pytest.MonkeyPatch) -> None:
    """Phone-code login on the fake cloud and a fresh Telegram runtime (the `fake_login` fixture)."""
    monkeypatch.setenv("BENTO_FAKE_TELEGRAM_MANUAL_LOGIN", "1")
    monkeypatch.delenv("BENTO_FAKE_TELEGRAM_2FA", raising=False)
    fresh_runtime()


def fresh_runtime() -> None:
    reset_telegram_runtime()
    reset_services()


def real_settings(data_dir: Path, cloud: Path, **fields: Any) -> Settings:
    """A migrated `data_dir` on the fake backend over the shared `cloud` directory."""
    (data_dir / "db").mkdir(parents=True, exist_ok=True)
    migrated_session_factory(data_dir / "db")
    return Settings(
        data_dir=str(data_dir),
        storage_backend="fake",
        fake_telegram_dir=str(cloud),  # type: ignore[arg-type]
        **fields,
    )


def sign_in(client: Any) -> None:
    phone = client.post("/api/account/login/phone", json={"phone": PHONE})
    assert phone.status_code == 200 and phone.json()["step"] == "code_required", phone.text
    code = client.post("/api/account/login/code", json={"code": FAKE_LOGIN_CODE})
    assert code.status_code == 200 and code.json()["step"] == "authorized", code.text


def create_vault(client: Any) -> dict[str, Any]:
    created = client.post("/api/vault")
    assert created.status_code == 200, created.text
    assert created.json()["vault"]["state"] == "ready"
    result: dict[str, Any] = created.json()
    return result


@contextlib.contextmanager
def peer_client(settings: Settings) -> Iterator[Any]:
    """A second app over `settings`, served while the test's own app keeps running (see the module docstring)."""
    if rust_target.enabled():
        from fastapi.testclient import TestClient

        from bento.interfaces.http.main import create_app

        with TestClient(create_app(settings)) as client:
            yield client
        return
    app = rust_target.RustApp(settings, launcher=rust_target.python_launcher_command())
    try:
        with rust_target.RustTestClient(app, WEB_BASE_URL, headers=dict(WEB_HEADERS)) as client:
            yield client
    finally:
        app.server.stop()
        tail = app.server.log_tail()
        if tail.strip():
            print(f"--- peer app log ({app.server.log_path}) ---\n{tail}")
        app.server.discard_workdir()
        app.cleanup()


# Storage pipeline state ---------------------------------------------------------------------------------------------


def local_pipeline(settings: Settings) -> StoragePipelineComponents:
    """The catalog, cache and content files of `settings.data_dir`, with no remote (seeding and inspection only)."""
    return build_storage_pipeline(settings, remote=lambda: None)


def original_ref(settings: Settings, asset_id: str) -> BlobRef | None:
    return asyncio.run(local_pipeline(settings).blob_refs.latest_for_asset(asset_id, BlobKind.ORIGINAL))


def uploaded(settings: Settings, *asset_ids: str) -> bool:
    """Every original is in the vault (its latest ref is a Telegram one)."""
    for asset_id in asset_ids:
        ref = original_ref(settings, asset_id)
        if ref is None or ref.backend != StorageBackend.TELEGRAM:
            return False
    return True


def run_jobs_until(client: Any, settings: Settings, done: Callable[[], bool], *, timeout: float = 60.0) -> None:
    """Runs the background jobs of `settings.data_dir` until `done()` (see the module docstring)."""
    if rust_target.enabled():
        client.app.server.run_worker_until(done, timeout=timeout)
        return
    from tests.integration.storage_pipeline.support import JobRunner

    from bento.infrastructure.storage_pipeline import get_storage_pipeline

    asyncio.run(JobRunner(get_storage_pipeline(settings)).run_all())
    assert done(), "the jobs ran without reaching the expected state"


def make_remote_only(settings: Settings, asset_id: str) -> BlobRef:
    """Drops the cached copy of an uploaded original, so only the vault holds it."""
    components = local_pipeline(settings)
    ref = asyncio.run(components.blob_refs.latest_for_asset(asset_id, BlobKind.ORIGINAL))
    assert ref is not None and ref.backend == StorageBackend.TELEGRAM
    asyncio.run(components.cache.remove((ref.id,)))
    assert asyncio.run(components.cache.lookup(ref.id)) is None
    return ref


def cached_path(settings: Settings, blob_id: str) -> Path | None:
    components = local_pipeline(settings)
    path = asyncio.run(components.cache.lookup(blob_id))
    if path is not None:
        assert path.is_relative_to(components.cache.directory)
    return path


def remote_parts_exist(cloud: Path, ref: BlobRef) -> list[bool]:
    """Whether each ciphertext part of `ref` is still a message of the fake cloud."""
    fake = FakeTelegramCloud(cloud)
    return [fake.message(part.channel_id, part.message_id) is not None for part in (p.remote() for p in ref.parts)]


def cut_network(cloud: Path, seconds: float = 120.0) -> None:
    """Every Telegram call of every app on `cloud` fails like an unreachable Telegram until `restore_network`."""
    FakeTelegramCloud(cloud).inject_fault("network", seconds=seconds)


def restore_network(cloud: Path) -> None:
    FakeTelegramCloud(cloud).clear_fault()


# Key store --------------------------------------------------------------------------------------------------------


def stored_secrets(settings: Settings) -> list[bytes]:
    """The device private key and the vault keys in an app's key store (what must never reach a response)."""
    store, crypto = wiring.key_store(settings), wiring.vault_crypto()
    values: list[bytes] = []
    identity = asyncio.run(store.get(DEVICE_IDENTITY))
    if identity is not None:
        values.append(crypto.device_identity_from_bytes(identity).private_key)
    keyring = asyncio.run(store.get(VAULT_KEYRING))
    if keyring is not None:
        values.extend(crypto.keyring_from_bytes(keyring).keys.values())
    return values


def vault_keys(settings: Settings) -> dict[int, bytes]:
    raw = asyncio.run(wiring.key_store(settings).get(VAULT_KEYRING))
    assert raw is not None
    return dict(wiring.vault_crypto().keyring_from_bytes(raw).keys)
