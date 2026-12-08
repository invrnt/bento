"""`VaultService`: the vault session port and the vault use cases (status, create, unlock, install, keys)."""

from __future__ import annotations

import contextlib
import secrets
from dataclasses import replace
from datetime import datetime

from bento.application.vault.codec import authorized, kit_check, layout_from_json, merge_keyrings
from bento.application.vault.constants import (
    BOOTSTRAP_PENDING_KEY,
    CREATED_AT_KEY,
    KEYRING_REVISION_KEY,
    LAYOUT_KEY,
    LOGGER,
    OTHER_VAULTS_KEY,
    RECOVERY_KIT_CHECK_KEY,
    RECOVERY_KIT_WRAP_KEY,
    SESSION_LOST_KEY,
)
from bento.application.vault.contracts import CreatedVault, RecoveryGroupMismatchError
from bento.application.vault.headers import unwrap_any
from bento.application.vault.recovery import VaultRecovery
from bento.domain.errors import (
    DomainError,
    IntegrityError,
    TelegramNotAvailableError,
    ValidationFailedError,
    VaultAlreadyExistsError,
    VaultCreationInProgressError,
    VaultNotFoundError,
)
from bento.domain.security import VaultKeyring
from bento.domain.sync import SyncState
from bento.domain.sync_state import DEVICE_REMOVED
from bento.domain.vault import (
    DEVICE_REMOVED_REASON,
    SESSION_CLOSED_REASON,
    VaultChannelRole,
    VaultCreationProgress,
    VaultCreationState,
    VaultCreationStep,
    VaultHeader,
    VaultLayout,
    VaultState,
    VaultStatus,
)
from bento.ports.key_store import VAULT_KEYRING


class VaultService(VaultRecovery):
    # VaultSessionPort (`current`, `require`, `device_identity` live in `VaultCore`; header and kit in `VaultRecovery`)

    async def status(self) -> VaultStatus:
        creation = self._creation
        if creation is not None and creation.state == VaultCreationState.RUNNING:
            # Answer from memory while `create` talks to Telegram: onboarding polls this for the steps.
            return VaultStatus(state=VaultState.NO_VAULT, creation=creation)
        status = await self._status()
        return replace(status, creation=creation) if creation is not None else status

    async def _status(self) -> VaultStatus:
        try:
            ports = self._telegram()
        except TelegramNotAvailableError:
            # Without build credentials nobody can sign in; the library keeps working locally.
            return VaultStatus(state=VaultState.SIGNED_OUT)
        if ports is None:
            return VaultStatus(state=VaultState.LOCAL_ONLY)
        account = await ports.account.status()
        if not account.authorized or account.account is None:
            # A device that was attached to a vault and lost its Telegram session (logged out, or closed from
            # another device) is not a new user: the app offers to reconnect instead of the first-run welcome.
            if await self._state.get_value(LAYOUT_KEY) is not None:
                removed = await self._removal_flag() is not None or await self._identity_removed(
                    await self._identities.get()
                )
                if (
                    not removed
                    and self._sync_signal() is not None
                    and await self._state.get_value(SESSION_LOST_KEY) is None
                ):
                    # After the next sign-in, hold `bootstrapping` until a pull has run: a removal keys message
                    # posted while this session was closed is found before the vault is ever reported ready.
                    await self._state.set_value(SESSION_LOST_KEY, self._clock.now().isoformat())
                return VaultStatus(
                    state=VaultState.SIGNED_OUT, reason=DEVICE_REMOVED_REASON if removed else SESSION_CLOSED_REASON
                )
            return VaultStatus(state=VaultState.SIGNED_OUT)
        local = await self._local(account.account)
        if local is not None:
            layout, keyring = local
            created_at = await self._state.get_value(CREATED_AT_KEY)
            kit = await self._recovery_kit_state(ports, layout, keyring)
            catching_up = await self._bootstrapping() or await self._catching_up_after_session_loss()
            return VaultStatus(
                state=VaultState.BOOTSTRAPPING if catching_up else VaultState.READY,
                vault_id=layout.vault_id,
                created_at=datetime.fromisoformat(created_at) if created_at else None,
                recovery_kit_saved=kit.saved,
                recovery_kit_stale=kit.stale,
                devices_count=len(await self._devices.list()),
                usage=await self._usage.usage(),
                other_vaults=int(await self._state.get_value(OTHER_VAULTS_KEY) or 0),
            )
        if await self._removal_flag() is not None:
            raw = await self._state.get_value(LAYOUT_KEY)
            created_at = await self._state.get_value(CREATED_AT_KEY)
            return VaultStatus(
                state=VaultState.LOCKED,
                vault_id=layout_from_json(raw)[0].vault_id if raw is not None else None,
                created_at=datetime.fromisoformat(created_at) if created_at else None,
                reason=DEVICE_REMOVED_REASON,
            )
        discovery = await self._discover(ports)
        if discovery.layout is None or discovery.header is None:
            return VaultStatus(state=VaultState.NO_VAULT)
        return VaultStatus(
            state=VaultState.LOCKED,
            vault_id=discovery.layout.vault_id,
            created_at=discovery.header.created_at,
            other_vaults=discovery.others,
        )

    async def install(self, layout: VaultLayout, keyring: VaultKeyring) -> VaultStatus:
        ports = self._require_ports()
        account = authorized(await ports.account.status())
        if keyring.vault_id != layout.vault_id:
            raise ValidationFailedError("The keyring belongs to another vault")
        identity = await self._identities.get()
        rejoining = await self._removal_flag() is not None
        if await self._identity_removed(identity):
            await self._renew_identity(identity)
        installed = await self._local(account)
        existing = await self._stored_keyring()
        if existing is not None and existing.vault_id == keyring.vault_id:
            keyring = merge_keyrings(existing, keyring)
        await self._write_keyring(keyring)
        if installed is None or installed[0] != layout:
            await self._state.set_value(BOOTSTRAP_PENDING_KEY, self._clock.now().isoformat())
        await self._save_layout(layout, account)
        if rejoining:
            # Sync stopped right before the keys message that removed this device; it is read again now.
            await self._state.delete_value(DEVICE_REMOVED)
        header = await self._verified_header(ports, layout, keyring)
        if header is not None:
            await self._state.set_value(CREATED_AT_KEY, header.created_at.isoformat())
        await self._register_device()
        await self._changed()
        return await self.status()

    async def update_keyring(self, keyring: VaultKeyring) -> None:
        context = await self.require()
        current = context.keyring
        if keyring.vault_id != current.vault_id:
            raise ValidationFailedError("The keyring belongs to another vault")
        if not set(current.keys) <= set(keyring.keys):
            raise ValidationFailedError("A rotated keyring must keep every older epoch")
        if any(keyring.keys[epoch] != key for epoch, key in current.keys.items()):
            raise IntegrityError("vault_keyring")
        if keyring.current_epoch < current.current_epoch:
            raise ValidationFailedError("The keyring epoch cannot go back")
        await self._write_keyring(keyring)

    async def forget_keys_after_removal(self) -> None:
        """This device was removed (sync saw a rotation without it): drop the vault keys, keep the local library."""
        await self._key_store.delete(VAULT_KEYRING)
        await self._state.set_value(KEYRING_REVISION_KEY, secrets.token_hex(8))
        self.invalidate()

    # Vault use cases

    async def create(self) -> CreatedVault:
        """First device: channels, folder, keys, header with the recovery wrap, device registration.

        Safe to retry after a crash: keys are stored before anything is published and the layout only after the
        header, so a half-created vault of this device is resumed (with a fresh recovery code) instead of duplicated.
        `status()` reports each step (`VaultStatus.creation`) while this runs.
        """
        if self._creation is not None and self._creation.state == VaultCreationState.RUNNING:
            raise VaultCreationInProgressError()
        self._creation = VaultCreationProgress.started()
        try:
            created = await self._create()
        except DomainError as exc:
            self._creation = self._creation.failed(exc.code)
            raise
        except Exception:
            self._creation = self._creation.failed("vault_creation_failed")
            raise
        self._creation = self._creation.finished()
        return replace(created, status=replace(created.status, creation=self._creation))

    def _creation_step(self, step: VaultCreationStep, state: VaultCreationState) -> None:
        if self._creation is not None:
            self._creation = self._creation.mark(step, state)

    def _channel_ready(self, role: VaultChannelRole) -> None:
        step = VaultCreationStep(role.value)
        self._creation_step(step, VaultCreationState.DONE)
        order = list(VaultCreationStep)
        following = order[order.index(step) + 1]
        self._creation_step(following, VaultCreationState.RUNNING)

    async def _create(self) -> CreatedVault:
        ports = self._require_ports()
        account = authorized(await ports.account.status())
        if await self._local(account) is not None:
            raise VaultAlreadyExistsError((await self._local_layout_id()) or "")
        discovery = await self._discover(ports, fresh=True)
        stored = await self._stored_keyring()
        created_at = self._clock.now()
        if discovery.layout is not None and discovery.header is not None:
            adopt = stored is not None and stored.vault_id == discovery.layout.vault_id
            if not adopt or stored is None or not self._verify(stored, discovery.header):
                raise VaultAlreadyExistsError(discovery.layout.vault_id)
            keyring, created_at = stored, discovery.header.created_at
        elif stored is not None and await self._find_layout(ports, stored.vault_id) is not None:
            keyring = stored
        else:
            keyring = self._crypto.generate_keyring(f"vlt_{secrets.token_hex(8)}")
            await self._write_keyring(keyring)
        self._creation_step(VaultCreationStep.FILES, VaultCreationState.RUNNING)
        layout = await ports.transport.create_vault(keyring.vault_id, on_channel=self._channel_ready)
        self._creation_step(VaultCreationStep.HEADER, VaultCreationState.RUNNING)
        recovery_code = self._crypto.generate_recovery_code()
        header = self._sign(
            VaultHeader(
                vault_id=keyring.vault_id,
                created_at=created_at,
                layout=layout,
                current_epoch=keyring.current_epoch,
                recovery=self._crypto.wrap_for_recovery(keyring, recovery_code),
            ),
            keyring,
        )
        await ports.transport.publish_header_text(layout, header.to_json())
        await self._state.set_value(CREATED_AT_KEY, header.created_at.isoformat())
        await self._state.set_value(OTHER_VAULTS_KEY, str(discovery.others if discovery.header is not None else 0))
        await self._state.set_value(BOOTSTRAP_PENDING_KEY, "0")
        await self._remember_kit(keyring.vault_id, recovery_code, header.recovery)
        await self._save_layout(layout, account)
        self._creation_step(VaultCreationStep.HEADER, VaultCreationState.DONE)
        self._creation_step(VaultCreationStep.DEVICE, VaultCreationState.RUNNING)
        await self._register_device()
        await self._changed()
        return CreatedVault(status=await self._status(), recovery_code=recovery_code)

    async def unlock(self, recovery_code: str) -> VaultStatus:
        """Open the account's vault on this device with the recovery kit."""
        ports = self._require_ports()
        authorized(await ports.account.status())
        code = self._crypto.normalize_recovery_code(recovery_code)
        discovery = await self._discover(ports, fresh=True)
        if discovery.layout is None or discovery.header is None:
            raise VaultNotFoundError()
        candidates = discovery.candidates or ((discovery.layout, discovery.header),)
        layout, header, keyring = unwrap_any(self._crypto, candidates, code)
        await self._state.set_value(OTHER_VAULTS_KEY, str(discovery.others))
        await self.install(layout, keyring)
        await self._remember_kit(header.vault_id, code, header.recovery)
        if header.recovery.confirmed_at is None:
            # Opening the vault with the code proves it was saved; tell every device. Unlock succeeded anyway.
            try:
                await self.update_header(self._confirming(header.recovery.nonce))
            except DomainError as exc:
                LOGGER.warning("Could not mark the recovery kit as saved after unlocking: %s", exc.code)
        return await self.status()

    async def confirm_recovery_kit(self, last_group: str) -> VaultStatus:
        """Mark the kit as saved, for every device, when the person types the last group of the newest code.

        The mark lives in the MAC-covered header (`recovery.confirmed_at`). It is only set while the header still
        carries the wrap whose code this device showed: a code rotated elsewhere in the meantime stays unconfirmed.
        """
        context = await self.require()
        expected = await self._state.get_value(RECOVERY_KIT_CHECK_KEY)
        if expected is None or not secrets.compare_digest(expected, kit_check(context.layout.vault_id, last_group)):
            raise RecoveryGroupMismatchError()
        await self.update_header(self._confirming(await self._state.get_value(RECOVERY_KIT_WRAP_KEY)))
        return await self.status()

    def invalidate(self) -> None:
        """Forget cached discovery, context, and recovery kit state (account changes, tests)."""
        self._discovery = None
        self._context = None
        self._kit = None
        self._current_header = None

    # Catching up with sync

    async def _bootstrapping(self) -> bool:
        """The sync engine reports a bootstrap, or it has not pulled since this device installed the vault."""
        sync = self._sync_signal()
        status = None
        if sync is not None:
            try:
                status = await sync.status()
            except DomainError:
                status = None
        if status is not None and status.state == SyncState.BOOTSTRAPPING:
            return True
        pending = await self._state.get_value(BOOTSTRAP_PENDING_KEY)
        if pending is None or pending == "0":
            return False
        if status is None:
            return True
        try:
            installed_at = datetime.fromisoformat(pending)
        except ValueError:
            installed_at = None
        if installed_at is not None and status.last_pull_at is not None and status.last_pull_at >= installed_at:
            await self._state.set_value(BOOTSTRAP_PENDING_KEY, "0")
            return False
        return True

    async def _catching_up_after_session_loss(self) -> bool:
        """Signed in again after the session was lost: wait for one pull newer than the loss (only with a sync
        engine to ask). The pull stops at a keys message that removed this device, which then reads as removed."""
        lost = await self._state.get_value(SESSION_LOST_KEY)
        if lost is None:
            return False
        sync = self._sync_signal()
        if sync is None:
            await self._state.delete_value(SESSION_LOST_KEY)
            return False
        try:
            status = await sync.status()
        except DomainError:
            return True
        try:
            lost_at = datetime.fromisoformat(lost)
        except ValueError:
            lost_at = None
        if lost_at is None or (status.last_pull_at is not None and status.last_pull_at >= lost_at):
            await self._state.delete_value(SESSION_LOST_KEY)
            return False
        with contextlib.suppress(DomainError):
            await sync.request_sync()
        return True
