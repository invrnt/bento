"""The vault header and its recovery kit: reading and publishing the header, generating and confirming kits.

Header trust (architecture § Header): a header counts as current only when it is MACed with this device's
current epoch. A removed device keeps older epochs, so an older-epoch header is only ever built upon by
`update_header` one epoch back and with a fresh recovery wrap (its recovery is never carried forward, and its
snapshot pointer only when this process verified that header while its epoch was current).
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import replace

from bento.application.vault.codec import kit_check
from bento.application.vault.constants import (
    LOGGER,
    RECOVERY_KIT_CHECK_KEY,
    RECOVERY_KIT_RECHECK_SECONDS,
    RECOVERY_KIT_SAVED_KEY,
    RECOVERY_KIT_WRAP_KEY,
)
from bento.application.vault.contracts import TelegramPorts
from bento.application.vault.core import CachedKit, VaultCore
from bento.application.vault.headers import delete_superseded_headers
from bento.domain.errors import (
    DomainError,
    IntegrityError,
    RecoveryCodeInvalidError,
    ValidationFailedError,
    VaultNotFoundError,
)
from bento.domain.security import RecoveryWrap, VaultKeyring
from bento.domain.vault import VaultHeader, VaultLayout


class VaultRecovery(VaultCore):
    async def read_header(self) -> VaultHeader | None:
        """The pinned header, only when MACed with this device's current epoch (None otherwise)."""
        ports = self._optional_ports()
        if ports is None:
            return None
        account = await ports.account.status()
        if not account.authorized or account.account is None:
            return None
        local = await self._local(account.account)
        if local is not None:
            header = await self._verified_header(ports, *local)
            # Remembered for a rotation that follows (`update_header` may keep this header's snapshot pointer).
            self._current_header = header
            return header
        discovery = await self._discover(ports)
        return discovery.header

    async def update_header(self, mutate: Callable[[VaultHeader], VaultHeader]) -> VaultHeader:
        """Publish the mutated header (nothing is posted when it does not change), then delete superseded headers.

        The base is the pinned header at this device's current epoch, or one epoch back when the mutation brings a
        fresh recovery wrap (the device that rotated, or anyone generating a new kit after an unfinished rotation).
        """
        context = await self.require()
        ports = self._require_ports()
        keyring = context.keyring
        header = await self._pinned_header(ports, context.layout, keyring)
        if header is None or header.current_epoch < keyring.current_epoch - 1:
            raise IntegrityError("vault_header")
        updated = mutate(header)
        if updated.vault_id != header.vault_id or updated.layout != header.layout:
            raise ValidationFailedError("The vault id and layout of a header cannot change")
        if header.current_epoch < keyring.current_epoch:
            if updated.recovery == header.recovery:
                # Its wrap holds an older keyring: carrying it forward would leave a kit that cannot open the vault.
                LOGGER.warning("The vault header is one key epoch behind; a new recovery kit is needed")
                self._kit = None
                raise IntegrityError("vault_header_stale")
            if updated.snapshot is not None and updated.snapshot == header.snapshot and header != self._current_header:
                LOGGER.warning("Dropped the snapshot pointer of an older-epoch header that this device did not verify")
                updated = replace(updated, snapshot=None)
        if updated.snapshot is not None and updated.snapshot.sha256 is None:
            # Written before pointers carried the document digest: never trusted at bootstrap, never published again.
            LOGGER.info("Dropped a snapshot pointer without a digest from the vault header")
            updated = replace(updated, snapshot=None)
        signed = self._sign(replace(updated, current_epoch=keyring.current_epoch, mac=None), keyring)
        if signed == header:
            return header
        message_id = await ports.transport.publish_header_text(context.layout, signed.to_json())
        self._current_header = signed
        await self._mirror_kit(signed)
        await delete_superseded_headers(self._state, ports.transport, context.layout, message_id)
        return signed

    async def remember_recovery_kit(self, recovery_code: str, wrap: RecoveryWrap) -> None:
        """Record the check of a recovery code this process generated elsewhere (key rotation), so the person can
        confirm that kit with its last group."""
        context = await self.require()
        await self._remember_kit(context.layout.vault_id, recovery_code, wrap)
        self._kit = None

    async def rotate_recovery_code(self) -> str:
        """A new recovery code wrapped into a new header; the previous code no longer opens the vault.

        Also the way out of a stale kit: it may build on a header one epoch back (see `update_header`).
        """
        context = await self.require()
        code = self._crypto.generate_recovery_code()
        wrap = self._crypto.wrap_for_recovery(context.keyring, code)
        await self.update_header(lambda header: replace(header, recovery=wrap))
        await self._remember_kit(context.layout.vault_id, code, wrap)
        self._kit = None
        return code

    async def verify_recovery_code(self, recovery_code: str) -> bool:
        """Whether the code opens the current kit; a stale kit (older-epoch header) opens nothing current."""
        found, header = await self._recovery_header()
        if not found:
            raise VaultNotFoundError()
        if header is None:
            return False
        try:
            self._crypto.unwrap_with_recovery(header.recovery, recovery_code, vault_id=header.vault_id)
        except (RecoveryCodeInvalidError, IntegrityError, ValidationFailedError):
            return False
        return True

    # Internals

    async def _recovery_header(self) -> tuple[bool, VaultHeader | None]:
        """`(vault found, header whose wrap a code must open)`: the current-epoch header when unlocked here."""
        ports = self._optional_ports()
        if ports is None:
            return False, None
        account = await ports.account.status()
        if not account.authorized or account.account is None:
            return False, None
        local = await self._local(account.account)
        if local is not None:
            return True, await self._verified_header(ports, *local)
        header = (await self._discover(ports)).header
        return header is not None, header

    async def _remember_kit(self, vault_id: str, recovery_code: str, wrap: RecoveryWrap) -> None:
        last_group = self._crypto.normalize_recovery_code(recovery_code).rsplit("-", 1)[-1]
        await self._state.set_value(RECOVERY_KIT_CHECK_KEY, kit_check(vault_id, last_group))
        await self._state.set_value(RECOVERY_KIT_WRAP_KEY, wrap.nonce)
        await self._state.set_value(RECOVERY_KIT_SAVED_KEY, "1" if wrap.confirmed_at is not None else "0")

    def _confirming(self, wrap_nonce: str | None) -> Callable[[VaultHeader], VaultHeader]:
        confirmed_at = self._clock.now()

        def mutate(header: VaultHeader) -> VaultHeader:
            recovery = header.recovery
            if recovery.confirmed_at is not None or (wrap_nonce is not None and recovery.nonce != wrap_nonce):
                return header
            return replace(header, recovery=replace(recovery, confirmed_at=confirmed_at))

        return mutate

    async def _recovery_kit_state(self, ports: TelegramPorts, layout: VaultLayout, keyring: VaultKeyring) -> CachedKit:
        """Vault-wide: the current header's wrap is confirmed. The local mirror answers when Telegram cannot.

        A pinned header of an older epoch (a rotation whose header never got published) wraps a keyring without the
        current key: its kit is stale and reported as not saved until a new kit is generated.
        """
        cached = self._kit
        if (
            cached is not None
            and cached.vault_id == layout.vault_id
            and self._monotonic() - cached.at < RECOVERY_KIT_RECHECK_SECONDS
        ):
            return cached
        try:
            header = await self._pinned_header(ports, layout, keyring)
        except DomainError as exc:
            LOGGER.debug("Vault header unavailable for the recovery kit state: %s", exc.code)
            header = None
        if header is not None and header.current_epoch < keyring.current_epoch:
            self._kit = CachedKit(vault_id=layout.vault_id, saved=False, at=self._monotonic(), stale=True)
            return self._kit
        if header is None or header.current_epoch != keyring.current_epoch:
            # Cached as well, so an unreachable or rate-limited Telegram is not asked again on every status call.
            saved = await self._state.get_value(RECOVERY_KIT_SAVED_KEY) == "1"
            self._kit = CachedKit(vault_id=layout.vault_id, saved=saved, at=self._monotonic())
            return self._kit
        await self._mirror_kit(header)
        assert self._kit is not None
        return self._kit

    async def _mirror_kit(self, header: VaultHeader) -> bool:
        """Cache the header's recovery kit state and keep the local fallback flag in step with it."""
        saved = header.recovery.confirmed_at is not None
        self._kit = CachedKit(vault_id=header.vault_id, saved=saved, at=self._monotonic())
        flag = "1" if saved else "0"
        if await self._state.get_value(RECOVERY_KIT_SAVED_KEY) != flag:
            await self._state.set_value(RECOVERY_KIT_SAVED_KEY, flag)
        return saved
