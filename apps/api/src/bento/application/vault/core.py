"""State and shared internals of the vault session: ports, local layout and keyring, discovery, device identity.

`VaultCore` holds every collaborator and in-process cache of `VaultService`; the header/recovery and use-case
layers (`recovery.py`, `service.py`) build on it.
"""

from __future__ import annotations

import contextlib
import json
import secrets
import time
from collections.abc import Callable
from dataclasses import dataclass

from bento.application.vault.codec import authorized, layout_from_json, layout_to_json
from bento.application.vault.constants import (
    ACCOUNT_RECHECK_SECONDS,
    DISCOVERY_TTL_SECONDS,
    KEYRING_REVISION_KEY,
    LAYOUT_KEY,
    LOGGER,
)
from bento.application.vault.contracts import (
    ChangeListener,
    DeviceDescription,
    StorageBackendPreferencePort,
    SyncSignalPort,
    TelegramPorts,
    TelegramResolver,
    VaultStatePort,
    VaultUsagePort,
)
from bento.application.vault.headers import parse_header, pinned_header, sign_header, sort_key, verify_header
from bento.application.vault.identity import DeviceIdentityStore
from bento.domain.account import TelegramAccount
from bento.domain.devices import Device
from bento.domain.errors import DomainError, TelegramNotAvailableError, VaultLockedError, VaultNotFoundError
from bento.domain.security import DeviceIdentity, VaultKeyring
from bento.domain.sync_codec import b64url_encode
from bento.domain.sync_state import DEVICE_REMOVED, REMOVED_DEVICES
from bento.domain.vault import VaultCreationProgress, VaultHeader, VaultLayout
from bento.ports.key_store import VAULT_KEYRING, KeyStorePort
from bento.ports.pairing import DeviceRepositoryPort
from bento.ports.repositories import ClockPort
from bento.ports.security import VaultCryptoPort
from bento.ports.vault import VaultContext


@dataclass(frozen=True, slots=True)
class CachedContext:
    token: tuple[str | None, str | None]
    context: VaultContext
    at: float


@dataclass(frozen=True, slots=True)
class CachedKit:
    vault_id: str
    saved: bool
    at: float
    stale: bool = False


@dataclass(frozen=True, slots=True)
class Discovery:
    layout: VaultLayout | None
    header: VaultHeader | None
    others: int
    at: float
    candidates: tuple[tuple[VaultLayout, VaultHeader], ...] = ()
    """Every vault of the account with a parseable header, newest `created_at` first."""


class VaultCore:
    def __init__(
        self,
        *,
        telegram: TelegramResolver,
        crypto: VaultCryptoPort,
        key_store: KeyStorePort,
        state: VaultStatePort,
        devices: DeviceRepositoryPort,
        usage: VaultUsagePort,
        device: DeviceDescription,
        clock: ClockPort,
        identities: DeviceIdentityStore | None = None,
        on_change: ChangeListener | None = None,
        backend_preference: StorageBackendPreferencePort | None = None,
        sync: Callable[[], SyncSignalPort | None] | None = None,
        monotonic: Callable[[], float] = time.monotonic,
    ) -> None:
        self._telegram = telegram
        self._crypto = crypto
        self._key_store = key_store
        self._state = state
        self._devices = devices
        self._usage = usage
        self._device = device
        self._clock = clock
        self._identities = identities or DeviceIdentityStore(key_store, crypto)
        self._on_change = on_change
        self._backend_preference = backend_preference
        self._sync = sync
        self._monotonic = monotonic
        self._discovery: Discovery | None = None
        self._context: CachedContext | None = None
        self._kit: CachedKit | None = None
        self._current_header: VaultHeader | None = None
        """Last header `read_header` verified at this device's current epoch, or that this process published."""
        self._creation: VaultCreationProgress | None = None

    async def current(self) -> VaultContext | None:
        """Cached in-process; re-read when the stored layout or keyring revision changes (and every 30 s)."""
        token = (await self._state.get_value(LAYOUT_KEY), await self._state.get_value(KEYRING_REVISION_KEY))
        cached = self._context
        if cached is not None and cached.token == token and self._monotonic() - cached.at < ACCOUNT_RECHECK_SECONDS:
            return cached.context
        self._context = None
        ports = self._optional_ports()
        if ports is None:
            return None
        account = await ports.account.status()
        if not account.authorized or account.account is None:
            return None
        local = await self._local(account.account)
        if local is None:
            return None
        layout, keyring = local
        context = VaultContext(
            layout=layout, keyring=keyring, device=await self._identities.get(), account=account.account
        )
        self._context = CachedContext(token=token, context=context, at=self._monotonic())
        return context

    async def require(self) -> VaultContext:
        context = await self.current()
        if context is not None:
            return context
        ports = self._telegram()
        if ports is None:
            raise VaultNotFoundError()
        account = authorized(await ports.account.status())
        local = await self._local(account)
        if local is not None:
            layout, keyring = local
            return VaultContext(layout=layout, keyring=keyring, device=await self._identities.get(), account=account)
        if await self._removal_flag() is not None:
            raise VaultLockedError()
        discovery = await self._discover(ports)
        if discovery.layout is None or discovery.header is None:
            raise VaultNotFoundError()
        raise VaultLockedError()

    async def device_identity(self) -> DeviceIdentity:
        """This device's identity. A removed device without usable vault keys gets a fresh one, so it joins
        again (pairing, recovery code) under a new id that peers have never seen removed."""
        identity = await self._identities.get()
        locked_out = await self._key_store.get(VAULT_KEYRING) is None or await self._removal_flag() is not None
        if locked_out and await self._identity_removed(identity):
            identity = await self._renew_identity(identity)
        return identity

    # Ports and local keys

    def _optional_ports(self) -> TelegramPorts | None:
        try:
            return self._telegram()
        except TelegramNotAvailableError:
            return None

    def _require_ports(self) -> TelegramPorts:
        ports = self._telegram()
        if ports is None:
            raise VaultNotFoundError()
        return ports

    def _sync_signal(self) -> SyncSignalPort | None:
        if self._sync is None:
            return None
        try:
            return self._sync()
        except (DomainError, NotImplementedError):
            return None

    async def _write_keyring(self, keyring: VaultKeyring) -> None:
        await self._key_store.put(VAULT_KEYRING, self._crypto.keyring_to_bytes(keyring))
        await self._state.set_value(KEYRING_REVISION_KEY, secrets.token_hex(8))
        self._context = None

    async def _stored_keyring(self) -> VaultKeyring | None:
        raw = await self._key_store.get(VAULT_KEYRING)
        return self._crypto.keyring_from_bytes(raw) if raw is not None else None

    async def _local(self, account: TelegramAccount) -> tuple[VaultLayout, VaultKeyring] | None:
        raw = await self._state.get_value(LAYOUT_KEY)
        if raw is None:
            return None
        layout, user_id = layout_from_json(raw)
        if user_id != account.user_id:
            return None
        keyring = await self._stored_keyring()
        if keyring is None or keyring.vault_id != layout.vault_id:
            return None
        if await self._removal_flag() is not None:
            return None
        return layout, keyring

    async def _local_layout_id(self) -> str | None:
        raw = await self._state.get_value(LAYOUT_KEY)
        return layout_from_json(raw)[0].vault_id if raw is not None else None

    async def _save_layout(self, layout: VaultLayout, account: TelegramAccount) -> None:
        await self._state.set_value(LAYOUT_KEY, layout_to_json(layout, account.user_id))
        self._discovery = None
        self._context = None

    # Discovery and header trust

    async def _discover(self, ports: TelegramPorts, *, fresh: bool = False) -> Discovery:
        cached = self._discovery
        if not fresh and cached is not None and self._monotonic() - cached.at < DISCOVERY_TTL_SECONDS:
            return cached
        candidates: list[tuple[VaultLayout, VaultHeader]] = []
        layouts = await ports.transport.find_vaults()
        for layout in layouts:
            header = parse_header(await ports.transport.read_header_text(layout))
            # `created_at` is unauthenticated here; the parser already refused naive timestamps.
            if header is not None and header.vault_id == layout.vault_id and header.layout == layout:
                candidates.append((layout, header))
        candidates.sort(key=lambda item: sort_key(item[1]), reverse=True)
        stored = await self._stored_keyring()
        # A device that holds keys picks the vault whose header its keyring authenticates.
        verified = [item for item in candidates if stored is not None and self._verify(stored, item[1])]
        chosen = verified[0] if verified else (candidates[0] if candidates else None)
        discovery = Discovery(
            layout=chosen[0] if chosen else None,
            header=chosen[1] if chosen else None,
            others=max(len(candidates) - 1, 0),
            at=self._monotonic(),
            candidates=tuple(candidates),
        )
        self._discovery = discovery
        return discovery

    async def _find_layout(self, ports: TelegramPorts, vault_id: str) -> VaultLayout | None:
        return next((layout for layout in await ports.transport.find_vaults() if layout.vault_id == vault_id), None)

    async def _verified_header(
        self, ports: TelegramPorts, layout: VaultLayout, keyring: VaultKeyring
    ) -> VaultHeader | None:
        """The pinned header when MACed with this device's current epoch: older epochs are held by removed devices."""
        header = await self._pinned_header(ports, layout, keyring)
        if header is None or header.current_epoch != keyring.current_epoch:
            return None
        return header

    async def _pinned_header(
        self, ports: TelegramPorts, layout: VaultLayout, keyring: VaultKeyring
    ) -> VaultHeader | None:
        """The pinned header MACed with any epoch this device holds (callers decide which epochs they accept)."""
        return await pinned_header(self._crypto, ports.transport, layout, keyring)

    def _verify(self, keyring: VaultKeyring, header: VaultHeader) -> bool:
        return verify_header(self._crypto, keyring, header)

    def _sign(self, header: VaultHeader, keyring: VaultKeyring) -> VaultHeader:
        return sign_header(self._crypto, header, keyring)

    # Device identity and removal

    async def _removal_flag(self) -> dict[str, object] | None:
        """The `sync_state` mark the sync engine leaves when this device was removed; cleared by `install`."""
        raw = await self._state.get_value(DEVICE_REMOVED)
        if raw is None:
            return None
        try:
            flag = json.loads(raw)
        except ValueError:
            flag = None
        return flag if isinstance(flag, dict) else {}

    async def _identity_removed(self, identity: DeviceIdentity) -> bool:
        flag = await self._removal_flag()
        if flag is not None and flag.get("device_id") == identity.device_id:
            return True
        row = await self._devices.get(identity.device_id)
        if row is not None and row.removed_at is not None:
            return True
        raw = await self._state.get_value(REMOVED_DEVICES)
        try:
            removed = json.loads(raw) if raw is not None else []
        except ValueError:
            removed = []
        return isinstance(removed, list) and identity.device_id in removed

    async def _renew_identity(self, previous: DeviceIdentity) -> DeviceIdentity:
        identity = await self._identities.renew(previous)
        LOGGER.info("This device was removed from the vault; it joins again with a new device identity")
        self._context = None
        return identity

    async def _register_device(self) -> None:
        identity = await self.device_identity()
        existing = await self._devices.get(identity.device_id)
        now = self._clock.now()
        await self._devices.save(
            Device(
                id=identity.device_id,
                name=existing.name if existing is not None else self._device.name,
                platform=existing.platform if existing is not None else self._device.platform,
                public_key=b64url_encode(identity.public_key),
                added_at=existing.added_at if existing is not None else now,
                telegram_auth_hash=existing.telegram_auth_hash if existing is not None else None,
                last_seen_at=now,
                removed_at=None,
                current=True,
            )
        )

    async def _changed(self) -> None:
        self._discovery = None
        self._context = None
        if self._backend_preference is not None:
            await self._backend_preference.prefer_telegram()
        sync = self._sync_signal()
        if sync is not None:
            with contextlib.suppress(DomainError):
                await sync.request_sync()
        if self._on_change is not None:
            await self._on_change()
