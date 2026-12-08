"""Relay transport flows: SPAKE2 handshake, encrypted application messages, and the guest's Telegram login."""

from __future__ import annotations

import asyncio
import contextlib
import logging
from typing import Any

from bento.application.pairing.codec import DEVICE_REMOVED_REASON, generate_pairing_code, pairing_error
from bento.application.pairing.core import _PairingCore
from bento.application.pairing.messages import (
    JoinRequest,
    MessageType,
    PeerMessage,
    VaultGrant,
    join_request_message,
    parse_peer_message,
    vault_grant_message,
)
from bento.application.pairing.session import (
    _LOGIN_IN_FLIGHT,
    _Abort,
    _Closed,
    _Command,
    _Event,
    _GuestLogin,
    _Peer,
    _rejection,
    _Session,
)
from bento.domain.account import LoginStep
from bento.domain.errors import DomainError, IntegrityError, ValidationFailedError
from bento.domain.pairing import PairingCode, PairingError, PairingPeer, PairingRole, PairingState, RoomMode
from bento.domain.security import VaultKeyring
from bento.domain.sync_codec import b64url_encode
from bento.ports.pairing import PairingChannelPort
from bento.ports.security import PairingCryptoSessionPort
from bento.ports.vault import VaultContext

logger = logging.getLogger("bento.pairing")


class _RelayFlows(_PairingCore):
    """Host and guest flows through the pairing relay."""

    async def _open_new_room(
        self, role: PairingRole, mode: RoomMode | None = None
    ) -> tuple[PairingCode, PairingChannelPort]:
        """Generate a code and open its room, regenerating while the nameplate is taken."""
        for _ in range(max(1, self._timeouts.nameplate_attempts)):
            code = generate_pairing_code()
            try:
                return code, await self._relay.open_room(code.nameplate, role, mode=mode)
            except PairingError as exc:
                if exc.code != "pairing_nameplate_taken":
                    raise
        raise pairing_error("pairing_relay_unavailable")

    async def _await_peer(self, session: _Session, channel: PairingChannelPort, *, opened: bool) -> None:
        """The side that opened the room (and shows the code) waits the whole session for someone to use it;
        the side that joined expects the opener to be there already."""
        if opened:
            if not await channel.wait_for_peer(self._remaining(session)):
                raise _Abort(PairingState.EXPIRED, "pairing_expired")
        elif not await channel.wait_for_peer(self._step_remaining(session)):
            raise _Abort(PairingState.FAILED, "pairing_room_not_found")

    async def _host_relay(
        self, session: _Session, channel: PairingChannelPort, context: VaultContext, *, opened: bool
    ) -> None:
        await self._await_peer(session, channel, opened=opened)
        self._set(session, PairingState.CONNECTED)
        assert session.code is not None
        crypto = self._crypto.host_session(session.code.password)
        await self._handshake(session, channel, crypto)
        session.pump = asyncio.create_task(self._pump(session, channel, crypto, PairingRole.GUEST))
        join = (await self._expect(session, self._step_deadline(session), MessageType.JOIN_REQUEST)).join
        assert join is not None
        await self._check_relay_guest(channel, crypto, join, context)
        session.peer = PairingPeer(device_name=join.device_name, platform=join.platform.value)
        self._set(session, PairingState.AWAITING_APPROVAL, sas=crypto.sas())

        token, authorized = join.login_token, join.telegram_authorized
        while True:
            event = await self._next(session, session.deadline)
            if isinstance(event, _Command):
                if event.kind == "approve":
                    break
                with contextlib.suppress(DomainError):
                    await self._send(channel, crypto, {"type": MessageType.REJECTED.value})
                raise _Abort(PairingState.REJECTED)
            message = self._peer_message(session, event)
            if message.type is MessageType.LOGIN_TOKEN:
                token = message.login_token
            elif message.type is MessageType.TELEGRAM_READY:
                authorized, token = True, None
            else:
                raise _Abort(PairingState.FAILED, "pairing_protocol")

        context = await self._vault.require()
        # Removal may have happened while the user looked at the emojis.
        await self._check_relay_guest(channel, crypto, join, context)
        authorization_hash = None
        if not authorized:
            authorization_hash = await self._authorize_guest(session, channel, crypto, token)
        context = await self._vault.require()
        sealed = self._vault_crypto.seal_for_device(
            join.public_key,
            self._vault_crypto.keyring_to_bytes(context.keyring),
            aad=context.layout.vault_id.encode("utf-8"),
        )
        await self._send(channel, crypto, vault_grant_message(context.layout, sealed))
        await self._record_device(join.device_id, join.device_name, join.platform, join.public_key, authorization_hash)
        logger.info("pairing %s granted vault access to a new device", session.id)
        while True:
            event = await self._next(session, session.deadline)
            if isinstance(event, _Command):
                continue
            message = self._peer_message(session, event, expired_state=PairingState.FAILED)
            if message.type is MessageType.DONE:
                self._finish(session, PairingState.COMPLETED)
                return
            if message.type not in {MessageType.LOGIN_TOKEN, MessageType.TELEGRAM_READY}:
                raise _Abort(PairingState.FAILED, "pairing_protocol")

    async def _check_relay_guest(
        self, channel: PairingChannelPort, crypto: PairingCryptoSessionPort, join: JoinRequest, context: VaultContext
    ) -> None:
        try:
            await self._check_new_device(join.device_id, join.public_key, context)
        except PairingError as exc:
            if exc.code == "pairing_device_removed":
                with contextlib.suppress(DomainError):
                    await self._send(
                        channel, crypto, {"type": MessageType.REJECTED.value, "reason": DEVICE_REMOVED_REASON}
                    )
            raise

    async def _authorize_guest(
        self, session: _Session, channel: PairingChannelPort, crypto: PairingCryptoSessionPort, token: bytes | None
    ) -> int | None:
        """Sign the guest in with `auth.acceptLoginToken`; fall back to the guest's own QR."""
        reason = "expired"
        for _ in range(max(1, self._timeouts.login_accept_attempts)):
            if token is None:
                await self._send(channel, crypto, {"type": MessageType.NEED_LOGIN_TOKEN.value})
                token, ready = await self._await_login_token(session)
                if ready:
                    return None
                if token is None:
                    continue
            try:
                accepted = await self._account.accept_login_token(token)
            except DomainError as exc:
                reason = "expired" if exc.code == "telegram_login_expired" else exc.code
                if reason != "expired":
                    break
                token = None
                continue
            return accepted.authorization_hash
        logger.info("pairing %s could not accept the login token: %s", session.id, reason)
        await self._send(channel, crypto, {"type": MessageType.TELEGRAM_LOGIN_FAILED.value, "reason": reason})
        self._set(session, PairingState.NEEDS_TELEGRAM_LOGIN)
        while True:
            event = await self._next(session, session.deadline)
            if isinstance(event, _Command):
                continue
            message = self._peer_message(session, event)
            if message.type is MessageType.TELEGRAM_READY:
                self._set(session, PairingState.APPROVING)
                return None
            if message.type is not MessageType.LOGIN_TOKEN:
                raise _Abort(PairingState.FAILED, "pairing_protocol")

    async def _await_login_token(self, session: _Session) -> tuple[bytes | None, bool]:
        deadline = min(session.deadline, self._now() + self._timeouts.login_token_wait)
        while True:
            event = await self._next(session, deadline)
            if event is None:
                if self._now() >= session.deadline:
                    raise _Abort(PairingState.EXPIRED, "pairing_expired")
                return None, False
            if isinstance(event, _Command):
                continue
            message = self._peer_message(session, event)
            if message.type is MessageType.LOGIN_TOKEN:
                return message.login_token, False
            if message.type is MessageType.TELEGRAM_READY:
                return None, True
            raise _Abort(PairingState.FAILED, "pairing_protocol")

    async def _guest_relay(
        self, session: _Session, channel: PairingChannelPort, code: PairingCode, *, opened: bool
    ) -> None:
        await self._await_peer(session, channel, opened=opened)
        self._set(session, PairingState.CONNECTED)
        crypto = self._crypto.guest_session(code.password)
        await self._handshake(session, channel, crypto)
        session.pump = asyncio.create_task(self._pump(session, channel, crypto, PairingRole.HOST))
        identity = await self._vault.device_identity()
        status = await self._account.status()
        if not status.authorized:
            status = await self._account.start_qr_login()
        login = _GuestLogin(authorized=status.authorized)
        if not login.authorized:
            login.sent_token = status.qr_token
            if login.sent_token is None:
                raise _Abort(PairingState.FAILED, "telegram_login_expired")
        info = await self._local_info()
        await self._send(
            channel,
            crypto,
            join_request_message(
                identity,
                name=info.name,
                platform=info.platform,
                app_version=info.app_version,
                login_token=login.sent_token,
            ),
        )
        self._set(session, PairingState.AWAITING_APPROVAL, sas=crypto.sas())

        grant: VaultGrant | None = None
        keyring: VaultKeyring | None = None
        next_poll = self._now() + self._timeouts.login_poll_interval
        while keyring is None or not login.authorized:
            wake = session.deadline if login.authorized else min(session.deadline, next_poll)
            event = await self._next(session, wake)
            if event is None:
                if self._now() >= session.deadline:
                    raise _Abort(PairingState.EXPIRED, "pairing_expired")
                await self._guest_poll(session, channel, crypto, login, grant_received=keyring is not None)
                interval = self._timeouts.login_poll_interval
                next_poll = self._now() + (min(interval, 0.5) if login.want_token else interval)
                continue
            if isinstance(event, _Command):
                continue
            message = self._peer_message(session, event)
            if message.type is MessageType.NEED_LOGIN_TOKEN:
                if login.authorized:
                    await self._send(channel, crypto, {"type": MessageType.TELEGRAM_READY.value})
                else:
                    login.want_token = True
                    next_poll = self._now()
            elif message.type is MessageType.TELEGRAM_LOGIN_FAILED:
                await self._guest_login_failed(session, channel, crypto, login)
                next_poll = self._now() + self._timeouts.login_poll_interval
            elif message.type is MessageType.REJECTED:
                raise _rejection(message.reason)
            elif message.type is MessageType.VAULT_GRANT and keyring is None:
                assert message.grant is not None
                grant = message.grant
                keyring = self._open_grant(
                    identity, grant.sealed_keyring, grant.layout.vault_id, aad=grant.layout.vault_id
                )
                if session.state is not PairingState.APPROVING:
                    self._set(session, PairingState.APPROVING)
                if not login.authorized:
                    login.grace_deadline = self._now() + self._timeouts.authorization_grace
                    next_poll = self._now()
            else:
                raise _Abort(PairingState.FAILED, "pairing_protocol")

        assert grant is not None
        if session.state is not PairingState.APPROVING:
            self._set(session, PairingState.APPROVING)
        session.telegram_login_url = None
        self._set(session, PairingState.BOOTSTRAPPING)
        await self._vault.install(grant.layout, keyring)
        await self._send(channel, crypto, {"type": MessageType.DONE.value})
        self._finish(session, PairingState.COMPLETED)

    async def _guest_poll(
        self,
        session: _Session,
        channel: PairingChannelPort,
        crypto: PairingCryptoSessionPort,
        login: _GuestLogin,
        *,
        grant_received: bool,
    ) -> None:
        """Advance this device's own Telegram login while it waits for the host."""
        status = await self._account.poll_login()
        if status.authorized:
            login.authorized = True
            session.telegram_login_url = None
            if not grant_received and (login.login_failed or login.want_token):
                await self._send(channel, crypto, {"type": MessageType.TELEGRAM_READY.value})
            login.want_token = False
            if session.state is PairingState.NEEDS_TELEGRAM_LOGIN:
                self._set(session, PairingState.APPROVING)
            return
        own_qr = login.login_failed or (
            grant_received and login.grace_deadline is not None and self._now() >= login.grace_deadline
        )
        if status.step in _LOGIN_IN_FLIGHT:
            # A cloud password (the host accepted the token) or a phone login the person started here: keep that
            # single login going; a new QR would reset it. The UI follows `/account` for the code/password step.
            session.telegram_login_url = None
            if session.state is not PairingState.NEEDS_TELEGRAM_LOGIN:
                self._set(session, PairingState.NEEDS_TELEGRAM_LOGIN)
            return
        if status.step is not LoginStep.QR_PENDING or status.qr_token is None:
            status = await self._account.start_qr_login()
            if status.qr_token is None:
                return
        if own_qr:
            session.telegram_login_url = status.qr_url
            if session.state is not PairingState.NEEDS_TELEGRAM_LOGIN:
                self._set(session, PairingState.NEEDS_TELEGRAM_LOGIN)
        elif not grant_received and status.qr_token != login.sent_token:
            assert status.qr_token is not None
            await self._send(
                channel,
                crypto,
                {"type": MessageType.LOGIN_TOKEN.value, "login_token_b64": b64url_encode(status.qr_token)},
            )
            login.sent_token = status.qr_token
            login.want_token = False

    async def _guest_login_failed(
        self, session: _Session, channel: PairingChannelPort, crypto: PairingCryptoSessionPort, login: _GuestLogin
    ) -> None:
        login.login_failed = True
        login.want_token = False
        if login.authorized:
            await self._send(channel, crypto, {"type": MessageType.TELEGRAM_READY.value})
            return
        status = await self._account.poll_login()
        if status.authorized:
            login.authorized = True
            await self._send(channel, crypto, {"type": MessageType.TELEGRAM_READY.value})
            return
        if status.step in _LOGIN_IN_FLIGHT:
            session.telegram_login_url = None
        else:
            if status.step is not LoginStep.QR_PENDING:
                status = await self._account.start_qr_login()
            session.telegram_login_url = status.qr_url
        self._set(session, PairingState.NEEDS_TELEGRAM_LOGIN)

    async def _handshake(
        self, session: _Session, channel: PairingChannelPort, crypto: PairingCryptoSessionPort
    ) -> None:
        """SPAKE2 then key confirmation; a mismatch aborts and burns the room."""
        await channel.send(crypto.start())
        try:
            crypto.finish(await channel.receive(self._step_remaining(session)))
        except IntegrityError:
            raise _Abort(PairingState.FAILED, "pairing_protocol") from None
        await channel.send(crypto.confirmation())
        try:
            crypto.verify_peer_confirmation(await channel.receive(self._step_remaining(session)))
        except IntegrityError:
            raise _Abort(PairingState.FAILED, "pairing_code_mismatch") from None

    async def _pump(
        self, session: _Session, channel: PairingChannelPort, crypto: PairingCryptoSessionPort, sender: PairingRole
    ) -> None:
        while True:
            try:
                frame = await channel.receive(3600.0)
            except PairingError as exc:
                if exc.code == "pairing_timeout":
                    continue
                session.events.put_nowait(_Closed(exc.code))
                return
            try:
                message = parse_peer_message(crypto.decrypt_message(frame), sender=sender)
            except (IntegrityError, PairingError, ValidationFailedError):
                session.events.put_nowait(_Closed("pairing_protocol"))
                return
            session.events.put_nowait(_Peer(message))

    async def _send(
        self, channel: PairingChannelPort, crypto: PairingCryptoSessionPort, message: dict[str, Any]
    ) -> None:
        await channel.send(crypto.encrypt_message(message))

    async def _expect(self, session: _Session, deadline: float, message_type: MessageType) -> PeerMessage:
        while True:
            event = await self._next(session, deadline)
            if isinstance(event, _Command):
                continue
            if event is None and self._now() < session.deadline:
                raise _Abort(PairingState.FAILED, "pairing_timeout")
            message = self._peer_message(session, event)
            if message.type is not message_type:
                raise _Abort(PairingState.FAILED, "pairing_protocol")
            return message

    def _peer_message(
        self, session: _Session, event: _Event | None, *, expired_state: PairingState = PairingState.EXPIRED
    ) -> PeerMessage:
        if event is None:
            raise _Abort(expired_state, "pairing_expired")
        if isinstance(event, _Closed):
            if event.code == "pairing_expired":
                raise _Abort(expired_state, event.code)
            raise _Abort(PairingState.FAILED, event.code)
        if not isinstance(event, _Peer):
            raise _Abort(PairingState.FAILED, "pairing_protocol")
        return event.message
