"""Ports, value types, and errors of the vault session."""

from __future__ import annotations

from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from typing import Protocol

from bento.domain.devices import DevicePlatform
from bento.domain.errors import DomainError
from bento.domain.sync import SyncStatus
from bento.domain.vault import VaultStatus, VaultUsage
from bento.ports.telegram import TelegramAccountPort, VaultTransportPort


class VaultStatePort(Protocol):
    """Device-local string values in `sync_state`."""

    async def get_value(self, key: str) -> str | None: ...

    async def set_value(self, key: str, value: str) -> None: ...

    async def delete_value(self, key: str) -> None: ...


class StorageBackendPreferencePort(Protocol):
    async def prefer_telegram(self) -> None:
        """Persist `storage_backend=telegram` when the saved choice is still `local` (a vault now exists)."""
        ...


class RecoveryGroupMismatchError(DomainError):
    def __init__(self) -> None:
        super().__init__("recovery_group_mismatch", "The last group does not match the newest recovery code")


class VaultUsagePort(Protocol):
    async def usage(self) -> VaultUsage:
        """Files and bytes in the library (from the catalog)."""
        ...


@dataclass(frozen=True, slots=True)
class DeviceDescription:
    name: str
    platform: DevicePlatform


@dataclass(frozen=True, slots=True)
class TelegramPorts:
    account: TelegramAccountPort
    transport: VaultTransportPort


class SyncSignalPort(Protocol):
    """The parts of `SyncStatusProviderPort` the vault session uses."""

    async def status(self) -> SyncStatus: ...

    async def request_sync(self) -> None: ...


TelegramResolver = Callable[[], TelegramPorts | None]
"""`None` in local storage mode; raises `TelegramNotAvailableError` when the build has no credentials."""

ChangeListener = Callable[[], Awaitable[None]]


@dataclass(frozen=True, slots=True)
class CreatedVault:
    status: VaultStatus
    recovery_code: str
