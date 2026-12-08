"""`PairingService`: the public pairing API, composed from the relay and Sync-channel fallback flows."""

from __future__ import annotations

import asyncio
import contextlib
import secrets
from datetime import timedelta
from typing import Any

from bento.application.pairing.codec import _RELAY_OUTDATED_MESSAGE, DEVICE_REMOVED_REASON, pairing_error
from bento.application.pairing.fallback_flow import _FallbackFlows
from bento.application.pairing.fallback_messages import FallbackKind, fallback_payload
from bento.application.pairing.relay_flow import _RelayFlows
from bento.application.pairing.session import PairingRequestView, PairingView, _Command
from bento.domain.errors import TelegramAccountError
from bento.domain.pairing import (
    PairingCode,
    PairingError,
    PairingPeer,
    PairingRole,
    PairingState,
    PairingTransport,
    PairingVaultInfo,
    RoomMode,
    can_transition,
)
from bento.domain.sync_codec import b64url_encode


class PairingService(_RelayFlows, _FallbackFlows):
    """Pairing sessions of this device. The constructor lives in `core._PairingCore`."""

    # Host (relay) -----------------------------------------------------------------------------

    async def host(self) -> PairingView:
        """Open a relay room and show its code. Requires an unlocked vault on this device."""
        self._prune()
        context = await self._vault.require()
        self._cancel_active(PairingRole.HOST, PairingTransport.RELAY)
        code, channel = await self._open_new_room(PairingRole.HOST)
        session = self._new_session(
            PairingRole.HOST, PairingTransport.RELAY, self._timeouts.session_ttl, code=code, shows_code=True
        )
        session.channel = channel
        self._start(session, self._host_relay(session, channel, context, opened=True))
        return self._view(session)

    async def add_device(self, code_text: str) -> PairingView:
        """Reverse flow, host side: join the room a new device opened and shows the code of.

        Only started from the in-app scanner or code field (never from a deep link). The code is kept for
        SPAKE2 but never shown; the explicit approval with matching emojis stays mandatory.
        """
        self._prune()
        code = PairingCode.parse(code_text)
        context = await self._vault.require()
        self._cancel_active(PairingRole.HOST, PairingTransport.RELAY)
        channel = await self._relay.open_room(code.nameplate, PairingRole.HOST, mode=RoomMode.JOIN)
        session = self._new_session(PairingRole.HOST, PairingTransport.RELAY, self._timeouts.session_ttl, code=code)
        session.channel = channel
        self._start(session, self._host_relay(session, channel, context, opened=False))
        return self._view(session)

    async def approve(self, pairing_id: str) -> PairingView:
        session = self._require_session(pairing_id)
        if session.role is not PairingRole.HOST or session.state is not PairingState.AWAITING_APPROVAL:
            raise PairingError("pairing_state_conflict", "This pairing cannot be approved now")
        self._set(session, PairingState.APPROVING)
        session.events.put_nowait(_Command("approve"))
        return self._view(session)

    async def reject(self, pairing_id: str) -> PairingView:
        session = self._require_session(pairing_id)
        if session.role is not PairingRole.HOST or session.state is not PairingState.AWAITING_APPROVAL:
            raise PairingError("pairing_state_conflict", "This pairing cannot be rejected now")
        session.events.put_nowait(_Command("reject"))
        await self._wait_for_change(session, self._timeouts.cleanup)
        return self._view(session)

    async def confirm(self, pairing_id: str) -> PairingView:
        """Guest of the Sync-channel fallback: the user saw the same emojis on the reviewing device.

        Until then the guest opens no grant; afterwards it accepts only a grant bound to the offer behind
        those emojis. Relay guests do not confirm: SPAKE2 with the out-of-band code already authenticates
        the host.
        """
        session = self._require_session(pairing_id)
        if (
            session.role is not PairingRole.GUEST
            or session.transport is not PairingTransport.TELEGRAM
            or session.state is not PairingState.AWAITING_APPROVAL
            or session.sas is None
        ):
            raise PairingError("pairing_state_conflict", "This pairing cannot be confirmed now")
        session.confirmed = True
        self._set(session, PairingState.APPROVING)
        session.events.put_nowait(_Command("confirm"))
        return self._view(session)

    async def cancel(self, pairing_id: str) -> PairingView:
        session = self._require_session(pairing_id)
        if session.state.terminal:
            return self._view(session)
        if not can_transition(session.state, PairingState.CANCELLED):
            raise PairingError("pairing_state_conflict", "This pairing can no longer be cancelled")
        self._finish(session, PairingState.CANCELLED)
        if session.task is not None:
            session.task.cancel()
            with contextlib.suppress(asyncio.CancelledError, Exception):
                await asyncio.wait_for(asyncio.shield(session.task), self._timeouts.cleanup + 1)
        return self._view(session)

    async def get(self, pairing_id: str) -> PairingView:
        return self._view(self._require_session(pairing_id))

    # Guest (relay) ----------------------------------------------------------------------------

    async def join(self, code_text: str) -> PairingView:
        """Join a host's room with a typed code or a `bento://`/`https` join link."""
        self._prune()
        code = PairingCode.parse(code_text)
        await self._require_not_paired()
        self._cancel_active(PairingRole.GUEST, None)
        channel = await self._relay.open_room(code.nameplate, PairingRole.GUEST)
        session = self._new_session(PairingRole.GUEST, PairingTransport.RELAY, self._timeouts.session_ttl)
        session.channel = channel
        self._start(session, self._guest_relay(session, channel, code, opened=False))
        return self._view(session)

    async def show_code(self) -> PairingView:
        """Reverse flow, guest side: open a room and show its code for an existing device to scan."""
        self._prune()
        await self._require_not_paired()
        self._cancel_active(PairingRole.GUEST, None)
        try:
            code, channel = await self._open_new_room(PairingRole.GUEST, RoomMode.OPEN)
        except PairingError as exc:
            if exc.code != "pairing_room_not_found":
                raise
            # A relay without `mode` support treats this as a guest joining a room nobody opened.
            outdated = PairingError("pairing_relay_unavailable", _RELAY_OUTDATED_MESSAGE)
            outdated.details = {"reason": "relay_outdated"}
            raise outdated from None
        session = self._new_session(
            PairingRole.GUEST, PairingTransport.RELAY, self._timeouts.session_ttl, code=code, shows_code=True
        )
        session.channel = channel
        self._start(session, self._guest_relay(session, channel, code, opened=True))
        return self._view(session)

    # Fallback through the Sync channel ---------------------------------------------------------

    async def request_access(self) -> PairingView:
        """Guest: post a `pair_request` to the Sync channel. Requires Telegram sign-in."""
        self._prune()
        login = await self._account.status()
        if not login.authorized:
            raise TelegramAccountError("telegram_not_authorized", "Sign in to Telegram before asking for access")
        await self._require_not_paired()
        layout, header = await self._discover_layout()
        identity = await self._vault.device_identity()
        info = await self._local_info()
        keys = self._crypto.fallback_keys()
        request_id = secrets.token_hex(16)
        payload = fallback_payload(
            FallbackKind.REQUEST,
            request_id,
            device_id=identity.device_id,
            device_name=info.name,
            platform=info.platform.value,
            public_key=b64url_encode(identity.public_key),
            commitment=keys.commitment(device_public_key=identity.public_key, request_id=request_id),
        )
        self._cancel_active(PairingRole.GUEST, None)
        ref = await self._post_fallback(layout, payload)
        session = self._new_session(
            PairingRole.GUEST, PairingTransport.TELEGRAM, self._timeouts.request_ttl, request_id=request_id
        )
        session.cleanup_layout = layout
        session.cleanup_ids.add(ref.message_id)
        session.vault = PairingVaultInfo(created_at=header.created_at)
        self._start(session, self._guest_fallback(session, layout, header, keys, identity, request_id, ref.message_id))
        return self._view(session)

    async def list_requests(self) -> tuple[PairingRequestView, ...]:
        """Host: pending fallback requests from new devices (newest last)."""
        self._prune()
        context = await self._vault.require()
        await self._scan(context)
        now = self._clock()
        ttl = timedelta(seconds=self._timeouts.request_ttl)
        return tuple(
            PairingRequestView(
                id=request.request_id,
                device_name=request.device_name,
                platform=request.platform,
                created_at=request.created_at,
            )
            for request in sorted(self._index.requests.values(), key=lambda item: item.message_id)
            if request.request_id not in self._index.answered and request.created_at + ttl > now
        )

    async def review_request(self, request_id: str) -> PairingView:
        """Host: post a `pair_offer` and wait briefly for the guest's reveal so the SAS can be shown."""
        self._prune()
        context = await self._vault.require()
        await self._scan(context)
        existing = self._index.subscribers.get(request_id)
        if existing is not None and not existing.state.terminal:
            return self._view(existing)
        request = self._index.requests.get(request_id)
        if request is None or request_id in self._index.answered:
            raise PairingError("pairing_request_not_found", "Pairing request not found")
        remaining = (request.created_at + timedelta(seconds=self._timeouts.request_ttl) - self._clock()).total_seconds()
        if remaining <= 0:
            raise pairing_error("pairing_request_expired")
        try:
            await self._check_new_device(request.device_id, request.public_key, context)
        except PairingError as exc:
            if exc.code == "pairing_device_removed":
                await self._post_reject(context.layout, request_id, reason=DEVICE_REMOVED_REASON)
            raise
        keys = self._crypto.fallback_keys()
        offer_fields: dict[str, Any] = {"eph_pub": b64url_encode(keys.public_key())}
        devices_count = sum(1 for device in await self._devices.list() if device.active)
        if devices_count:
            offer_fields["devices"] = devices_count
        session = self._new_session(PairingRole.HOST, PairingTransport.TELEGRAM, remaining, request_id=request_id)
        session.peer = PairingPeer(device_name=request.device_name, platform=request.platform.value)
        self._index.subscribers[request_id] = session
        if request_id in self._index.revealed:
            # The guest already took someone else's offer and ignores later ones: say so instead of waiting.
            self._index.answered.add(request_id)
            self._finish(session, PairingState.FAILED, "pairing_request_taken")
            return self._view(session)
        try:
            offer = await self._post_fallback(
                context.layout, fallback_payload(FallbackKind.OFFER, request_id, **offer_fields)
            )
        except BaseException:
            self._finish(session, PairingState.FAILED, "pairing_internal")
            raise
        self._set(session, PairingState.CONNECTED)
        self._start(session, self._host_fallback(session, context, request, keys, offer.message_id))
        await self._wait_for_change(session, self._timeouts.review_wait)
        return self._view(session)

    async def approve_request(self, request_id: str) -> PairingView:
        return await self.approve(self._request_session(request_id).id)

    async def reject_request(self, request_id: str) -> PairingView:
        """Host: decline a fallback request (`pair_reject`), whether or not it was reviewed."""
        self._prune()
        session = self._index.subscribers.get(request_id)
        if session is not None and session.state is PairingState.AWAITING_APPROVAL:
            return await self.reject(session.id)
        context = await self._vault.require()
        request = self._index.requests.get(request_id)
        if request is None and session is None:
            raise PairingError("pairing_request_not_found", "Pairing request not found")
        await self._post_reject(context.layout, request_id)
        if session is None:
            assert request is not None
            session = self._new_session(PairingRole.HOST, PairingTransport.TELEGRAM, 0.0, request_id=request_id)
            session.peer = PairingPeer(device_name=request.device_name, platform=request.platform.value)
        if not session.state.terminal:
            self._finish(session, PairingState.REJECTED)
            if session.task is not None:
                session.task.cancel()
        return self._view(session)

    async def close(self) -> None:
        """Cancel every running session (API shutdown)."""
        self._closed = True
        tasks = []
        for session in self._sessions.values():
            if not session.state.terminal:
                self._finish(session, PairingState.CANCELLED)
            if session.task is not None and not session.task.done():
                session.task.cancel()
                tasks.append(session.task)
        if tasks:
            await asyncio.wait(tasks, timeout=self._timeouts.cleanup + 1)
