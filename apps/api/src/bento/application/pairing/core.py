"""State shared by every pairing flow: dependencies, the session table and state machine, and device checks."""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import uuid
from collections.abc import Awaitable, Callable, Coroutine
from datetime import datetime, timedelta
from typing import Any

from bento.application.pairing.codec import _ERROR_MESSAGES, pairing_error
from bento.application.pairing.session import (
    _SAS_STATES,
    CommitmentVerifier,
    LocalDeviceInfo,
    PairingTimeouts,
    PairingView,
    _Abort,
    _Event,
    _FallbackIndex,
    _Session,
    _utcnow,
)
from bento.domain.devices import Device, DevicePlatform
from bento.domain.errors import DomainError, IntegrityError, ValidationFailedError
from bento.domain.pairing import (
    PairingCode,
    PairingError,
    PairingRole,
    PairingSession,
    PairingState,
    PairingTransport,
    can_transition,
)
from bento.domain.security import DeviceIdentity, VaultKeyring
from bento.domain.sync_codec import b64url_encode
from bento.domain.vault import VaultState, VaultStatus
from bento.ports.device import NotifierPort
from bento.ports.pairing import DeviceRepositoryPort, PairingRelayPort
from bento.ports.security import PairingCryptoFactoryPort, VaultCryptoPort
from bento.ports.sync import SyncStateRepositoryPort
from bento.ports.telegram import TelegramAccountPort, VaultTransportPort
from bento.ports.vault import VaultContext, VaultSessionPort

logger = logging.getLogger("bento.pairing")


class _PairingCore:
    """Base of `PairingService`; the relay and fallback flows are mixins over it."""

    def __init__(
        self,
        *,
        relay: PairingRelayPort,
        crypto: PairingCryptoFactoryPort,
        vault_crypto: VaultCryptoPort,
        vault: VaultSessionPort,
        account: TelegramAccountPort,
        transport: VaultTransportPort,
        devices: DeviceRepositoryPort,
        verify_commitment: CommitmentVerifier,
        local_device: Callable[[], Awaitable[LocalDeviceInfo]] | LocalDeviceInfo,
        sync_state: SyncStateRepositoryPort | None = None,
        timeouts: PairingTimeouts | None = None,
        clock: Callable[[], datetime] = _utcnow,
        notifier: NotifierPort | None = None,
    ) -> None:
        self._relay = relay
        self._notifier = notifier
        self._crypto = crypto
        self._vault_crypto = vault_crypto
        self._vault = vault
        self._account = account
        self._transport = transport
        self._devices = devices
        self._verify_commitment = verify_commitment
        self._local_device = local_device
        self._sync_state = sync_state
        self._timeouts = timeouts or PairingTimeouts()
        self._clock = clock
        self._sessions: dict[str, _Session] = {}
        self._index = _FallbackIndex()
        self._closed = False

    def __repr__(self) -> str:
        return f"PairingService(sessions={len(self._sessions)})"

    # Grants ------------------------------------------------------------------------------------

    def _open_grant(self, identity: DeviceIdentity, sealed: bytes, vault_id: str, *, aad: str) -> VaultKeyring:
        try:
            plaintext = self._vault_crypto.open_sealed(identity, sealed, aad=aad.encode("utf-8"))
            keyring = self._vault_crypto.keyring_from_bytes(plaintext)
        except (IntegrityError, ValidationFailedError):
            raise _Abort(PairingState.FAILED, "pairing_grant_invalid") from None
        if keyring.vault_id != vault_id:
            raise _Abort(PairingState.FAILED, "pairing_grant_invalid")
        return keyring

    # Shared helpers ---------------------------------------------------------------------------

    async def _check_new_device(self, device_id: str, public_key: bytes, context: VaultContext) -> None:
        """A guest may not impersonate this device or an active device with another key, nor reuse a removed id."""
        if device_id == context.device.device_id:
            raise pairing_error("pairing_protocol")
        existing = await self._devices.get(device_id)
        if existing is not None and existing.active and existing.public_key != b64url_encode(public_key):
            raise pairing_error("pairing_protocol")
        await self._refuse_removed_device(device_id, existing)

    async def _refuse_removed_device(self, device_id: str, existing: Device | None) -> None:
        """Removal is final for a device id: re-adding it would revive the grants and access other devices
        already refuse. The guest has to join with a new identity, i.e. a new id."""
        if existing is not None and not existing.active:
            raise pairing_error("pairing_device_removed")
        if device_id in await self._remembered_removed_device_ids():
            raise pairing_error("pairing_device_removed")

    async def _remembered_removed_device_ids(self) -> frozenset[str]:
        """Ids listed as removed by accepted keys messages (`sync_state`), even without a registry row."""
        if self._sync_state is None:
            return frozenset()
        from bento.domain.sync_state import REMOVED_DEVICES  # the sync package imports this module

        raw = await self._sync_state.get_value(REMOVED_DEVICES)
        try:
            stored = json.loads(raw) if raw else []
        except ValueError:
            return frozenset()
        return frozenset(item for item in stored if isinstance(item, str)) if isinstance(stored, list) else frozenset()

    async def _record_device(
        self,
        device_id: str,
        name: str,
        platform: DevicePlatform,
        public_key: bytes,
        authorization_hash: int | None,
    ) -> None:
        existing = await self._devices.get(device_id)
        # Never clears `removed_at`: checked before every grant, and again here.
        await self._refuse_removed_device(device_id, existing)
        now = self._clock()
        await self._devices.save(
            Device(
                id=device_id,
                name=name,
                platform=platform,
                public_key=b64url_encode(public_key),
                added_at=now,
                telegram_auth_hash=authorization_hash
                if authorization_hash is not None
                else (existing.telegram_auth_hash if existing is not None else None),
                last_seen_at=now,
                removed_at=None,
                current=False,
            )
        )

    async def _require_not_paired(self) -> VaultStatus:
        status = await self._vault.status()
        if status.state in {VaultState.READY, VaultState.BOOTSTRAPPING}:
            raise PairingError("pairing_already_paired", "This device already has access to the vault")
        return status

    async def _local_info(self) -> LocalDeviceInfo:
        info = self._local_device if isinstance(self._local_device, LocalDeviceInfo) else await self._local_device()
        for device in await self._devices.list():
            if device.current:
                return LocalDeviceInfo(name=device.name, platform=device.platform, app_version=info.app_version)
        return info

    def _new_session(
        self,
        role: PairingRole,
        transport: PairingTransport,
        ttl_seconds: float,
        *,
        code: PairingCode | None = None,
        request_id: str | None = None,
        shows_code: bool = False,
    ) -> _Session:
        session = _Session(
            id=f"pair_{uuid.uuid4().hex}",
            role=role,
            transport=transport,
            state=PairingState.WAITING,
            expires_at=self._clock() + timedelta(seconds=ttl_seconds),
            deadline=self._now() + ttl_seconds,
            code=code,
            request_id=request_id,
            shows_code=shows_code,
        )
        self._sessions[session.id] = session
        return session

    def _start(self, session: _Session, flow: Coroutine[Any, Any, None]) -> None:
        session.task = asyncio.create_task(self._run(session, flow), name=f"pairing-{session.role.value}")
        session.task.add_done_callback(lambda _task: self._after_task(session, flow))

    def _after_task(self, session: _Session, flow: Coroutine[Any, Any, None]) -> None:
        """A task cancelled before its first step never ran `_run`: close the flow and clean up here."""
        if session.started:
            return
        flow.close()
        self._finish(session, PairingState.CANCELLED)
        if not session.cleaned and not self._closed:
            with contextlib.suppress(RuntimeError):
                asyncio.get_running_loop().create_task(self._cleanup(session))

    async def _run(self, session: _Session, flow: Coroutine[Any, Any, None]) -> None:
        """Run a flow; cleanup (channel close, Sync message deletion) happens before the final state is shown."""
        session.started = True
        outcome: tuple[PairingState, str | None, str | None] | None = None
        try:
            await flow
        except _Abort as abort:
            outcome = (abort.state, abort.code, None)
        except asyncio.CancelledError:
            outcome = (PairingState.CANCELLED, None, None)
        except PairingError as exc:
            expired = exc.code in {"pairing_expired", "pairing_request_expired"}
            outcome = (PairingState.EXPIRED if expired else PairingState.FAILED, exc.code, exc.message)
        except DomainError as exc:
            outcome = (PairingState.FAILED, exc.code, exc.message)
        except Exception:
            logger.exception("pairing %s failed unexpectedly", session.id)
            outcome = (PairingState.FAILED, "pairing_internal", None)
        finally:
            try:
                await self._cleanup(session)
            finally:
                if outcome is not None:
                    self._finish(session, *outcome)
                elif not session.state.terminal:
                    self._finish(session, PairingState.FAILED, "pairing_internal")

    async def _cleanup(self, session: _Session) -> None:
        if session.pump is not None:
            session.pump.cancel()
        if session.channel is not None:
            with contextlib.suppress(Exception):
                await asyncio.wait_for(session.channel.close(), self._timeouts.cleanup)
        await self._delete_fallback_messages(session)
        session.cleaned = True

    async def _delete_fallback_messages(self, session: _Session) -> None:
        """The guest removes its pairing messages (and, once paired, the whole exchange) from the Sync channel."""
        if session.cleanup_layout is None or not session.cleanup_ids:
            return
        ids = tuple(sorted(session.cleanup_ids))
        session.cleanup_ids.clear()
        try:
            await asyncio.wait_for(
                self._transport.delete_sync_messages(session.cleanup_layout, ids), self._timeouts.cleanup
            )
        except Exception:  # noqa: BLE001 - best-effort cleanup of Sync messages
            logger.warning("pairing %s could not delete its Sync messages", session.id)

    def _set(self, session: _Session, state: PairingState, *, sas: tuple[str, ...] | None = None) -> None:
        if session.state.terminal:
            raise _Abort(session.state, session.error_code)
        if not can_transition(session.state, state):
            logger.error("pairing %s: invalid transition %s -> %s", session.id, session.state.value, state.value)
            raise _Abort(PairingState.FAILED, "pairing_internal")
        logger.info("pairing %s: %s -> %s", session.id, session.state.value, state.value)
        session.state = state
        if sas is not None:
            session.sas = tuple(sas)
        self._notify(session)

    def _finish(
        self, session: _Session, state: PairingState, code: str | None = None, message: str | None = None
    ) -> None:
        if session.state.terminal:
            return
        if not can_transition(session.state, state):
            state, code = PairingState.FAILED, code or "pairing_internal"
        logger.info(
            "pairing %s: %s -> %s%s", session.id, session.state.value, state.value, f" ({code})" if code else ""
        )
        session.state = state
        if state is not PairingState.COMPLETED and code is not None:
            session.error_code = code
            session.error_message = message or _ERROR_MESSAGES.get(code, "Pairing failed")
        session.telegram_login_url = None
        session.finished_at = self._now()
        self._notify(session)

    def _notify(self, session: _Session) -> None:
        session.changed.set()
        session.changed = asyncio.Event()

    async def _wait_for_change(self, session: _Session, timeout: float) -> None:
        changed = session.changed
        with contextlib.suppress(TimeoutError):
            await asyncio.wait_for(changed.wait(), max(0.0, timeout))

    async def _next(self, session: _Session, deadline: float) -> _Event | None:
        remaining = deadline - self._now()
        if remaining <= 0:
            return None
        try:
            return await asyncio.wait_for(session.events.get(), remaining)
        except TimeoutError:
            return None

    def _view(self, session: _Session) -> PairingView:
        show_code = session.shows_code and not session.state.terminal
        login_url = session.telegram_login_url if session.state is PairingState.NEEDS_TELEGRAM_LOGIN else None
        return PairingView(
            session=PairingSession(
                id=session.id,
                role=session.role,
                transport=session.transport,
                state=session.state,
                expires_at=session.expires_at,
                code=session.code if show_code else None,
                peer=session.peer,
                sas=session.sas if session.state in _SAS_STATES else None,
                needs_telegram_qr=login_url is not None,
                error_code=session.error_code,
                vault=session.vault,
            ),
            telegram_login_url=login_url,
            error_message=session.error_message,
        )

    def _require_session(self, pairing_id: str) -> _Session:
        self._prune()
        session = self._sessions.get(pairing_id)
        if session is None:
            raise PairingError("pairing_not_found", "Pairing not found")
        return session

    def _request_session(self, request_id: str) -> _Session:
        session = self._index.subscribers.get(request_id)
        if session is None:
            raise PairingError("pairing_not_found", "Review this request first")
        return session

    def _cancel_active(self, role: PairingRole, transport: PairingTransport | None) -> None:
        for session in list(self._sessions.values()):
            if session.role is not role or (transport is not None and session.transport is not transport):
                continue
            if session.state.terminal or not can_transition(session.state, PairingState.CANCELLED):
                continue
            if session.transport is PairingTransport.TELEGRAM and session.role is PairingRole.HOST:
                continue
            self._finish(session, PairingState.CANCELLED)
            if session.task is not None:
                session.task.cancel()

    def _prune(self) -> None:
        now = self._now()
        for session_id, session in list(self._sessions.items()):
            if session.finished_at is not None and now - session.finished_at > self._timeouts.terminal_retention:
                del self._sessions[session_id]
                if session.request_id is not None and self._index.subscribers.get(session.request_id) is session:
                    del self._index.subscribers[session.request_id]
        cutoff = self._clock() - timedelta(seconds=self._timeouts.request_ttl)
        for request_id, request in list(self._index.requests.items()):
            if request.created_at < cutoff and request_id not in self._index.subscribers:
                del self._index.requests[request_id]
                self._index.answered.discard(request_id)
                self._index.revealed.discard(request_id)

    def _remaining(self, session: _Session) -> float:
        return max(0.0, session.deadline - self._now())

    def _step_remaining(self, session: _Session) -> float:
        return min(self._timeouts.step, self._remaining(session))

    def _step_deadline(self, session: _Session) -> float:
        return min(session.deadline, self._now() + self._timeouts.step)

    @staticmethod
    def _now() -> float:
        return asyncio.get_running_loop().time()
