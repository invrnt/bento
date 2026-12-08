"""Sync-channel fallback flows: commit-then-reveal offers, SAS confirmation, grants, and the host's request index."""

from __future__ import annotations

import logging
from dataclasses import replace
from datetime import timedelta
from typing import Any

from bento.application.pairing.codec import (
    DEVICE_REMOVED_REASON,
    MAX_FALLBACK_MESSAGE_BYTES,
    MAX_FALLBACK_TEXT_CHARS,
    MAX_PENDING_GRANTS,
    pairing_error,
)
from bento.application.pairing.core import _PairingCore
from bento.application.pairing.fallback_messages import (
    FallbackKind,
    FallbackMessage,
    FallbackRequest,
    fallback_payload,
    parse_fallback_message,
)
from bento.application.pairing.session import _Abort, _Command, _Fallback, _rejection, _Session
from bento.domain.errors import DomainError, IntegrityError, ValidationFailedError, VaultNotFoundError
from bento.domain.pairing import PairingError, PairingState, PairingVaultInfo
from bento.domain.security import DeviceIdentity, VaultKeyring
from bento.domain.sync import SyncMessageKind, SyncMessageRef
from bento.domain.sync_codec import b64url_encode
from bento.domain.vault import VaultHeader, VaultLayout, canonical_json
from bento.ports.device import pairing_request
from bento.ports.security import FallbackPairingKeysPort
from bento.ports.vault import VaultContext

logger = logging.getLogger("bento.pairing")


class _FallbackFlows(_PairingCore):
    """Guest and host flows through the Sync channel, for guests already signed in to Telegram."""

    async def _post_reject(self, layout: VaultLayout, request_id: str, *, reason: str | None = None) -> None:
        """Tell the guest (best effort) and hide the request on this device."""
        self._index.answered.add(request_id)
        fields = {"reason": reason} if reason is not None else {}
        try:
            await self._post_fallback(layout, fallback_payload(FallbackKind.REJECT, request_id, **fields))
        except DomainError as exc:
            logger.warning("could not post a pairing rejection: %s", exc.code)

    async def _guest_fallback(
        self,
        session: _Session,
        layout: VaultLayout,
        header: VaultHeader,
        keys: FallbackPairingKeysPort,
        identity: DeviceIdentity,
        request_id: str,
        request_message_id: int,
    ) -> None:
        """Take the first offer, show its emojis, and install a grant only after the user confirms them here.

        Anyone with channel access (Telegram itself, a removed device whose session is still alive) can
        answer first. The commitment stops them from choosing emojis, so their offer shows emojis that the
        reviewing device does not; the user's confirmation on this device is what rules them out.
        """
        cursor = request_message_id
        host_eph: bytes | None = None
        related: set[int] = {request_message_id}
        pending: list[bytes] = []
        while True:
            refs = await self._transport.list_sync_messages(layout, after_message_id=cursor, limit=100)
            for ref in refs:
                cursor = max(cursor, ref.message_id)
                message = await self._read_fallback(layout, ref)
                if message is None or message.request_id != request_id:
                    continue
                related.add(ref.message_id)
                if message.kind is FallbackKind.OFFER and host_eph is None:
                    assert message.eph_pub is not None
                    host_eph = message.eph_pub
                    sas = keys.sas_with(
                        host_eph,
                        request_id=request_id,
                        guest_device_public_key=identity.public_key,
                        guest_ephemeral_public_key=keys.public_key(),
                        host_ephemeral_public_key=host_eph,
                    )
                    reveal = await self._post_fallback(
                        layout,
                        fallback_payload(
                            FallbackKind.REVEAL,
                            request_id,
                            eph_pub=b64url_encode(keys.public_key()),
                            offer=b64url_encode(host_eph),
                        ),
                    )
                    session.cleanup_ids.add(reveal.message_id)
                    related.add(reveal.message_id)
                    session.vault = replace(session.vault or PairingVaultInfo(), devices_count=message.devices_count)
                    self._set(session, PairingState.CONNECTED)
                    self._set(session, PairingState.AWAITING_APPROVAL, sas=sas)
                elif message.kind is FallbackKind.GRANT and host_eph is not None:
                    # Kept unopened until the user confirms the emojis of the offer we answered.
                    assert message.grant is not None
                    if len(pending) < MAX_PENDING_GRANTS:
                        pending.append(message.grant)
                elif message.kind is FallbackKind.REJECT:
                    raise _rejection(message.reason)
            if session.confirmed and host_eph is not None:
                while pending:
                    keyring = self._accept_fallback_grant(session, layout, keys, identity, host_eph, pending.pop(0))
                    if keyring is None:
                        continue
                    await self._verify_granted_keyring(layout, header, keyring)
                    self._set(session, PairingState.BOOTSTRAPPING)
                    session.cleanup_ids |= related
                    await self._vault.install(layout, keyring)
                    await self._delete_fallback_messages(session)
                    self._finish(session, PairingState.COMPLETED)
                    return
            if len(refs) >= 100:
                continue
            event = await self._next(
                session, min(session.deadline, self._now() + self._timeouts.fallback_poll_interval)
            )
            if event is None and self._now() >= session.deadline:
                raise _Abort(PairingState.EXPIRED, "pairing_request_expired")

    def _accept_fallback_grant(
        self,
        session: _Session,
        layout: VaultLayout,
        keys: FallbackPairingKeysPort,
        identity: DeviceIdentity,
        host_eph: bytes,
        grant: bytes,
    ) -> VaultKeyring | None:
        """The keyring in a grant made by the confirmed offer's host, or None for anyone else's grant."""
        assert session.request_id is not None
        request_id = session.request_id
        try:
            sealed = keys.open_grant(
                host_eph,
                grant,
                request_id=request_id,
                guest_device_public_key=identity.public_key,
                guest_ephemeral_public_key=keys.public_key(),
                host_ephemeral_public_key=host_eph,
            )
        except IntegrityError:
            # Anyone with channel access can post a grant: ignore it and keep waiting.
            logger.warning("pairing %s ignored a grant from someone other than the confirmed device", session.id)
            return None
        return self._open_grant(identity, sealed, layout.vault_id, aad=request_id)

    async def _verify_granted_keyring(self, layout: VaultLayout, shown: VaultHeader, keyring: VaultKeyring) -> None:
        """Defence in depth: the granted keyring must MAC the pinned header of the vault the user was shown.

        Only at the keyring's current epoch (architecture § Header): a removed device keeps older epochs and can
        MAC and pin an older header, so an older-epoch header proves nothing about the grant.
        """
        text = await self._transport.read_header_text(layout)  # None when the pinned header was edited
        if text is None:
            raise _Abort(PairingState.FAILED, "pairing_grant_invalid")
        try:
            header = VaultHeader.from_json(text)
        except ValidationFailedError:
            raise _Abort(PairingState.FAILED, "pairing_grant_invalid") from None
        valid = (
            header.vault_id == layout.vault_id
            and header.layout == layout
            and header.created_at == shown.created_at
            and header.current_epoch == keyring.current_epoch
            and self._vault_crypto.verify_header_mac(keyring, header.canonical_unsigned_bytes(), header.mac)
        )
        if not valid:
            raise _Abort(PairingState.FAILED, "pairing_grant_invalid")

    async def _host_fallback(
        self,
        session: _Session,
        context: VaultContext,
        request: FallbackRequest,
        keys: FallbackPairingKeysPort,
        offer_message_id: int,
    ) -> None:
        host_eph = keys.public_key()
        guest_eph = b""
        while session.sas is None:
            event = await self._next(
                session, min(session.deadline, self._now() + self._timeouts.fallback_poll_interval)
            )
            if event is None:
                if self._now() >= session.deadline:
                    raise _Abort(PairingState.EXPIRED, "pairing_request_expired")
                await self._scan(context)
                continue
            if not isinstance(event, _Fallback):
                continue
            message = event.message
            if message.kind in {FallbackKind.GRANT, FallbackKind.REJECT}:
                raise self._request_taken(request.request_id)
            if message.kind is not FallbackKind.REVEAL:
                continue
            assert message.eph_pub is not None
            # A reveal older than our offer, or naming another offer, answers someone else's offer.
            if message.message_id < offer_message_id or (
                message.offer_eph_pub is not None and message.offer_eph_pub != host_eph
            ):
                raise self._request_taken(request.request_id)
            if not self._verify_commitment(
                request.commitment,
                eph_pub=message.eph_pub,
                device_public_key=request.public_key,
                request_id=request.request_id,
            ):
                raise _Abort(PairingState.FAILED, "pairing_commitment_mismatch")
            guest_eph = message.eph_pub
            sas = keys.sas_with(
                guest_eph,
                request_id=request.request_id,
                guest_device_public_key=request.public_key,
                guest_ephemeral_public_key=guest_eph,
                host_ephemeral_public_key=host_eph,
            )
            self._set(session, PairingState.AWAITING_APPROVAL, sas=sas)

        while True:
            event = await self._next(session, session.deadline)
            if event is None:
                raise _Abort(PairingState.EXPIRED, "pairing_request_expired")
            if isinstance(event, _Fallback):
                if event.message.kind in {FallbackKind.GRANT, FallbackKind.REJECT}:
                    raise self._request_taken(request.request_id)
                continue
            if not isinstance(event, _Command):
                continue
            if event.kind == "reject":
                await self._post_reject(context.layout, request.request_id)
                raise _Abort(PairingState.REJECTED)
            context = await self._vault.require()
            try:
                await self._check_new_device(request.device_id, request.public_key, context)
            except PairingError as exc:
                if exc.code == "pairing_device_removed":
                    await self._post_reject(context.layout, request.request_id, reason=DEVICE_REMOVED_REASON)
                raise
            sealed = self._vault_crypto.seal_for_device(
                request.public_key,
                self._vault_crypto.keyring_to_bytes(context.keyring),
                aad=request.request_id.encode("utf-8"),
            )
            # Sealed to the device key and authenticated by the exchange whose SAS the user just compared.
            grant = keys.seal_grant(
                guest_eph,
                sealed,
                request_id=request.request_id,
                guest_device_public_key=request.public_key,
                guest_ephemeral_public_key=guest_eph,
                host_ephemeral_public_key=host_eph,
            )
            await self._post_fallback(
                context.layout, fallback_payload(FallbackKind.GRANT, request.request_id, grant=b64url_encode(grant))
            )
            self._index.answered.add(request.request_id)
            await self._record_device(
                request.device_id, request.device_name, request.platform, request.public_key, None
            )
            logger.info("pairing %s granted vault access through the Sync channel", session.id)
            self._finish(session, PairingState.COMPLETED)
            return

    def _request_taken(self, request_id: str) -> _Abort:
        """Another device (maybe not the user's) answered first: stop listing the request and say so here."""
        self._index.answered.add(request_id)
        return _Abort(PairingState.FAILED, "pairing_request_taken")

    async def _scan(self, context: VaultContext) -> None:
        """Advance the host cursor over pairing messages, indexing requests and notifying reviews."""
        layout = context.layout
        async with self._index.lock:
            if self._index.vault_id != layout.vault_id:
                self._index.reset(layout.vault_id)
            if self._index.cursor is None:
                self._index.cursor = await self._initial_cursor(layout)
            known = set(self._index.requests)
            for _ in range(50):
                refs = await self._transport.list_sync_messages(layout, after_message_id=self._index.cursor, limit=100)
                for ref in refs:
                    self._index.cursor = max(self._index.cursor, ref.message_id)
                    message = await self._read_fallback(layout, ref)
                    if message is not None:
                        self._index_message(message, own_device_id=context.device.device_id)
                if len(refs) < 100:
                    break
            self._announce_requests(known)

    def _announce_requests(self, known: set[str]) -> None:
        """`pairing_request` once per request this scan found that is still waiting for an answer."""
        if self._notifier is None:
            return
        ttl = timedelta(seconds=self._timeouts.request_ttl)
        now = self._clock()
        for request_id, request in self._index.requests.items():
            if request_id in known or request_id in self._index.answered or request.created_at + ttl <= now:
                continue
            self._notifier.emit(
                pairing_request(request_id, device_name=request.device_name, platform=request.platform.value)
            )

    def _index_message(self, message: FallbackMessage, *, own_device_id: str) -> None:
        index = self._index
        if message.kind is FallbackKind.REQUEST:
            request = message.request
            if request is not None and request.device_id != own_device_id and request.request_id not in index.requests:
                index.requests[request.request_id] = request
            return
        if message.kind in {FallbackKind.GRANT, FallbackKind.REJECT}:
            index.answered.add(message.request_id)
        elif message.kind is FallbackKind.REVEAL:
            index.revealed.add(message.request_id)
        subscriber = index.subscribers.get(message.request_id)
        if subscriber is not None and not subscriber.state.terminal:
            subscriber.events.put_nowait(_Fallback(message))

    async def _initial_cursor(self, layout: VaultLayout) -> int:
        """Largest message id older than the request TTL: galloping then binary search on message dates."""
        since = self._clock() - timedelta(seconds=self._timeouts.request_ttl + 60)

        async def first_after(message_id: int) -> SyncMessageRef | None:
            refs = await self._transport.list_sync_messages(layout, after_message_id=message_id, limit=1)
            return refs[0] if refs else None

        first = await first_after(0)
        if first is None or first.created_at >= since:
            return 0
        low, step, high = first.message_id, 64, None
        while high is None:
            probe = await first_after(low + step)
            if probe is None or probe.created_at >= since:
                high = low + step
            else:
                low, step = probe.message_id, step * 2
        while high - low > 1:
            middle = (low + high) // 2
            probe = await first_after(middle)
            if probe is None or probe.created_at >= since or probe.message_id > high:
                high = middle
            else:
                low = probe.message_id
        return low

    async def _read_fallback(self, layout: VaultLayout, ref: SyncMessageRef) -> FallbackMessage | None:
        if ref.kind is not SyncMessageKind.PAIRING:
            return None
        if ref.edited:
            # Bento never edits pairing messages; an edited one may say anything (an offer swapped for another).
            logger.warning("Integrity: ignored the edited pairing message %s", ref.message_id)
            return None
        text = ref.text
        if text is None:
            if not ref.filename.endswith(SyncMessageKind.PAIRING.suffix):
                return None
            if not 0 < ref.size_bytes <= MAX_FALLBACK_MESSAGE_BYTES:
                return None
            try:
                text = (await self._transport.download_sync_document(layout, ref.message_id)).decode("utf-8")
            except (DomainError, UnicodeDecodeError):
                return None
        return parse_fallback_message(text, message_id=ref.message_id, created_at=ref.created_at)

    async def _post_fallback(self, layout: VaultLayout, payload: dict[str, Any]) -> SyncMessageRef:
        text = canonical_json(payload).decode("utf-8")
        if len(text) <= MAX_FALLBACK_TEXT_CHARS:
            return await self._transport.post_sync_text(layout, SyncMessageKind.PAIRING, text)
        return await self._transport.post_sync_document(layout, SyncMessageKind.PAIRING, text.encode("utf-8"))

    async def _discover_layout(self) -> tuple[VaultLayout, VaultHeader]:
        """The only vault of this account with a readable header. Several vaults are never chosen between:
        whoever can create channels in the account (Telegram itself) could otherwise steer the new device."""
        candidates: list[tuple[VaultLayout, VaultHeader]] = []
        for layout in await self._transport.find_vaults():
            text = await self._transport.read_header_text(layout)
            try:
                header = VaultHeader.from_json(text) if text is not None else None
            except ValidationFailedError:
                header = None
            # Same rules as `VaultService` discovery: the parser refuses naive timestamps, `created_at` orders
            # nothing, and the header must name the layout it is pinned in.
            if header is not None and header.vault_id == layout.vault_id and header.layout == layout:
                candidates.append((layout, header))
        if not candidates:
            raise VaultNotFoundError()
        if len(candidates) > 1:
            raise pairing_error("pairing_vault_ambiguous")
        return candidates[0]
