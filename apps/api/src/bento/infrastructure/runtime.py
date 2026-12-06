"""Process-wide selection of the Telegram implementation for the configured storage backend."""

from __future__ import annotations

import asyncio
import importlib
import os
import threading
import weakref
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from bento.adapters.fake_telegram import (
    FakeRemotePartStore,
    FakeTelegramAccount,
    FakeTelegramChats,
    FakeTelegramCloud,
    FakeTelegramOptions,
    FakeTelegramSession,
    FakeVaultTransport,
)
from bento.domain.errors import TelegramNotAvailableError
from bento.infrastructure.settings import Settings, fake_telegram_directory
from bento.ports.key_store import KeyStorePort
from bento.ports.telegram import RemotePartStorePort, TelegramAccountPort, TelegramChatsPort, VaultTransportPort

MTPROTO_RUNTIME_MODULE = "bento.infrastructure.mtproto.runtime"


@dataclass(frozen=True, slots=True)
class TelegramRuntime:
    account: TelegramAccountPort
    transport: VaultTransportPort
    parts: RemotePartStorePort
    chats: TelegramChatsPort


_lock = threading.Lock()
_cached: tuple[tuple[str, ...], TelegramRuntime] | None = None
# MTProto runtimes per event loop: a Telethon client (and the transfer semaphores) belongs to the loop it first
# ran on. Android runs the API and the worker as two loops in one process, and the worker gets a new loop after
# each restart; sharing one client made every upload fail with "The asyncio event loop must not change".
_per_loop: weakref.WeakKeyDictionary[asyncio.AbstractEventLoop, tuple[tuple[str, ...], TelegramRuntime]] = (
    weakref.WeakKeyDictionary()
)


def get_telegram_runtime(settings: Settings, key_store: KeyStorePort) -> TelegramRuntime | None:
    """`None` for local storage. Cached per process (per event loop for MTProto): the first key store wins until
    `reset_telegram_runtime()`."""
    global _cached  # noqa: PLW0603 - process-wide runtime singleton
    if settings.storage_backend == "local":
        return None
    key = _cache_key(settings)
    loop = _running_loop() if settings.storage_backend != "fake" else None
    with _lock:
        if loop is not None:
            entry = _per_loop.get(loop)
            if entry is not None and entry[0] == key:
                return entry[1]
            runtime = _create_runtime(settings, key_store)
            _per_loop[loop] = (key, runtime)
            return runtime
        if _cached is not None and _cached[0] == key:
            return _cached[1]
        runtime = _create_runtime(settings, key_store)
        _cached = (key, runtime)
        return runtime


def reset_telegram_runtime() -> None:
    """Forget the cached runtimes (tests, account reloads, settings changes)."""
    global _cached  # noqa: PLW0603 - process-wide runtime singleton
    with _lock:
        _cached = None
        _per_loop.clear()


def _running_loop() -> asyncio.AbstractEventLoop | None:
    try:
        return asyncio.get_running_loop()
    except RuntimeError:
        return None


def create_fake_telegram_runtime(
    directory: Path | str,
    key_store: KeyStorePort,
    *,
    options: FakeTelegramOptions | None = None,
    environ: Mapping[str, str] | None = None,
    clock: Callable[[], float] | None = None,
    device_model: Callable[[], Awaitable[str]] | None = None,
    remote_cloud: Any = None,
) -> TelegramRuntime:
    """An uncached fake runtime (`remote_cloud`: a `RemoteFakeTelegramCloud` replacing the directory); call twice with different key stores to simulate two devices in one process.

    `device_model` makes the instance announce that name at sign-in (as MTProto does with `Bento (<suffix>)`).
    """
    resolved = options or FakeTelegramOptions.from_environ(os.environ if environ is None else environ)
    cloud: Any = remote_cloud
    if cloud is None:
        cloud = FakeTelegramCloud(directory) if clock is None else FakeTelegramCloud(directory, clock=clock)
    session = FakeTelegramSession(cloud, key_store, resolved, device_model=device_model)
    return TelegramRuntime(
        account=FakeTelegramAccount(session),
        transport=FakeVaultTransport(session),
        parts=FakeRemotePartStore(session),
        chats=FakeTelegramChats(session),
    )


def approve_fake_telegram_logins(settings: Settings) -> int:
    """Approve every pending QR login of the configured fake cloud (blocking; dev route and tests)."""
    return fake_telegram_cloud(settings).approve_pending_logins()


def fake_telegram_cloud(settings: Settings) -> Any:
    """The configured fake cloud: `fake-telegram-serve` at `fake_telegram_url`, else the shared directory."""
    url = settings.fake_telegram_url.strip()
    if url:
        from bento.adapters.fake_telegram.remote import RemoteFakeTelegramCloud

        return RemoteFakeTelegramCloud(url, Path(settings.data_dir) / "cache" / "fake-telegram-remote")
    return FakeTelegramCloud(fake_telegram_directory(settings))


def _create_runtime(settings: Settings, key_store: KeyStorePort) -> TelegramRuntime:
    if settings.storage_backend == "fake":
        options = FakeTelegramOptions.from_environ(os.environ, app_name=f"{settings.app_name} {settings.app_version}")
        remote = fake_telegram_cloud(settings) if settings.fake_telegram_url.strip() else None
        return create_fake_telegram_runtime(
            fake_telegram_directory(settings),
            key_store,
            options=options,
            device_model=bento_device_model(key_store),
            remote_cloud=remote,
        )
    try:
        module: Any = importlib.import_module(MTPROTO_RUNTIME_MODULE)
    except ModuleNotFoundError as exc:
        parts = MTPROTO_RUNTIME_MODULE.split(".")
        if exc.name in {".".join(parts[:index]) for index in range(1, len(parts) + 1)}:
            raise TelegramNotAvailableError() from exc
        raise
    return module.create_mtproto_runtime(settings, key_store)


def bento_device_model(key_store: KeyStorePort) -> Callable[[], Awaitable[str]]:
    """`Bento (<last 6 chars of device_id>)` for this device, creating its identity on first use."""
    from bento.adapters.security import VaultCrypto
    from bento.application.devices import telegram_device_model
    from bento.application.vault import DeviceIdentityStore

    identities = DeviceIdentityStore(key_store, VaultCrypto())

    async def provide() -> str:
        return telegram_device_model((await identities.get()).device_id)

    return provide


def _cache_key(settings: Settings) -> tuple[str, ...]:
    if settings.storage_backend == "fake":
        if settings.fake_telegram_url.strip():
            return ("fake-remote", settings.fake_telegram_url.strip(), str(Path(settings.data_dir).resolve()))
        return ("fake", str(fake_telegram_directory(settings).resolve()))
    return (settings.storage_backend, str(Path(settings.data_dir).resolve()))
