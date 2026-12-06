"""Reverse relay flow: the new device shows the code (`show_code`) and an existing device adds it (`add_device`)."""

from __future__ import annotations

import asyncio
import time
from collections.abc import Awaitable, Callable

import pytest
from tests.unit.pairing.pairing_doubles import UNIT, MemoryRelay, make_unit_device, with_timeouts

from bento.adapters.security import VaultCrypto
from bento.application.pairing import PairingView
from bento.domain.errors import VaultLockedError
from bento.domain.pairing import PairingError, PairingRole, PairingState, PairingTransport, RoomMode

CRYPTO = VaultCrypto()


async def _until(get: Callable[[], Awaitable[PairingView]], *states: PairingState, timeout: float = 5.0) -> PairingView:
    deadline = time.monotonic() + timeout
    view = await get()
    while view.session.state not in states:
        assert time.monotonic() < deadline, f"stuck in {view.session.state} ({view.session.error_code})"
        await asyncio.sleep(0.005)
        view = await get()
    return view


def test_new_device_shows_the_code_and_an_existing_device_adds_it() -> None:
    async def scenario() -> None:
        relay = MemoryRelay()
        host = make_unit_device(relay, crypto=CRYPTO, keyring=CRYPTO.generate_keyring("vlt_unit"))
        guest = make_unit_device(relay, crypto=CRYPTO, keyring=None, authorized=False, name="Nuevo · Linux")
        host.account.on_accept = lambda _token: setattr(guest.account, "authorized", True)

        shown = await guest.service.show_code()
        assert shown.session.role is PairingRole.GUEST and shown.session.transport is PairingTransport.RELAY
        assert shown.session.state is PairingState.WAITING
        code = shown.session.code
        assert code is not None, "the new device shows its own code"

        added = await host.service.add_device(code.add_link())
        assert added.session.role is PairingRole.HOST and added.session.code is None, "the scanned code is never echoed"
        assert relay.opened == [(code.nameplate, PairingRole.GUEST), (code.nameplate, PairingRole.HOST)]
        assert relay.modes == [RoomMode.OPEN, RoomMode.JOIN]

        host_waiting = await _until(lambda: host.service.get(added.session.id), PairingState.AWAITING_APPROVAL)
        guest_waiting = await _until(lambda: guest.service.get(shown.session.id), PairingState.AWAITING_APPROVAL)
        assert host_waiting.session.sas == guest_waiting.session.sas and host_waiting.session.sas
        assert host_waiting.session.code is None
        assert guest_waiting.session.code == code, "the guest keeps showing its live code"
        assert host_waiting.session.peer is not None and host_waiting.session.peer.device_name == "Nuevo · Linux"

        await host.service.approve(added.session.id)
        host_done = await _until(lambda: host.service.get(added.session.id), PairingState.COMPLETED)
        guest_done = await _until(lambda: guest.service.get(shown.session.id), PairingState.COMPLETED)
        assert host_done.session.code is None and guest_done.session.code is None
        assert guest.vault.keyring == host.vault.keyring
        assert host.account.accepted == [b"token-0"]
        assert guest.vault.identity.device_id in host.devices.items
        await host.service.close()
        await guest.service.close()

    asyncio.run(scenario())


def test_add_device_refuses_bad_codes_locked_vaults_and_missing_rooms() -> None:
    async def scenario() -> None:
        relay = MemoryRelay()
        host = make_unit_device(relay, crypto=CRYPTO, keyring=CRYPTO.generate_keyring("vlt_unit"))
        with pytest.raises(PairingError) as invalid:
            await host.service.add_device("not a code")
        assert invalid.value.code == "pairing_code_invalid"
        locked = make_unit_device(relay, crypto=CRYPTO, keyring=None)
        with pytest.raises(VaultLockedError):
            await locked.service.add_device("K7Q2-MXR9-T4WA")
        with pytest.raises(PairingError) as missing:
            await host.service.add_device("K7Q2-MXR9-T4WA")
        assert missing.value.code == "pairing_room_not_found"
        # A host cannot join a room another host opened (that is the original flow's room).
        other = make_unit_device(relay, crypto=CRYPTO, keyring=CRYPTO.generate_keyring("vlt_unit"))
        hosted = await other.service.host()
        assert hosted.session.code is not None
        with pytest.raises(PairingError) as same_role:
            await host.service.add_device(hosted.session.code.format())
        assert same_role.value.code == "pairing_room_not_found"
        await other.service.close()

    asyncio.run(scenario())


def test_show_code_is_refused_on_a_paired_device() -> None:
    async def scenario() -> None:
        paired = make_unit_device(MemoryRelay(), crypto=CRYPTO, keyring=CRYPTO.generate_keyring("vlt_unit"))
        with pytest.raises(PairingError) as already:
            await paired.service.show_code()
        assert already.value.code == "pairing_already_paired"

    asyncio.run(scenario())


def test_show_code_on_an_outdated_relay_is_reported_as_such() -> None:
    async def scenario() -> None:
        guest = make_unit_device(MemoryRelay(supports_mode=False), crypto=CRYPTO, keyring=None)
        with pytest.raises(PairingError) as outdated:
            await guest.service.show_code()
        assert outdated.value.code == "pairing_relay_unavailable"
        assert outdated.value.details == {"reason": "relay_outdated"}

    asyncio.run(scenario())


def test_show_code_waits_the_whole_session_then_expires() -> None:
    async def scenario() -> None:
        relay = MemoryRelay()
        guest = make_unit_device(
            relay, crypto=CRYPTO, keyring=None, timeouts=with_timeouts(UNIT, session_ttl=0.4, step=0.05)
        )
        shown = await guest.service.show_code()
        await asyncio.sleep(0.15)
        still = await guest.service.get(shown.session.id)
        assert still.session.state is PairingState.WAITING, (
            "the step timeout does not apply to the side showing the code"
        )
        assert still.session.code is not None
        expired = await _until(lambda: guest.service.get(shown.session.id), PairingState.EXPIRED)
        assert expired.session.error_code == "pairing_expired" and expired.session.code is None
        room = relay.rooms[relay.opened[0][0]]
        assert room.guest is not None and room.guest.closed

    asyncio.run(scenario())


def test_add_device_without_a_waiting_guest_fails_after_one_step() -> None:
    async def scenario() -> None:
        # An old relay ignores `mode=join` and opens the room for the host; nobody ever joins it.
        relay = MemoryRelay(supports_mode=False)
        host = make_unit_device(
            relay, crypto=CRYPTO, keyring=CRYPTO.generate_keyring("vlt_unit"), timeouts=with_timeouts(UNIT, step=0.05)
        )
        added = await host.service.add_device("K7Q2-MXR9-T4WA")
        failed = await _until(lambda: host.service.get(added.session.id), PairingState.FAILED, timeout=2.0)
        assert failed.session.error_code == "pairing_room_not_found"

    asyncio.run(scenario())


def test_a_new_show_code_cancels_the_previous_guest_session() -> None:
    async def scenario() -> None:
        guest = make_unit_device(MemoryRelay(), crypto=CRYPTO, keyring=None)
        first = await guest.service.show_code()
        second = await guest.service.show_code()
        assert (await guest.service.get(first.session.id)).session.state is PairingState.CANCELLED
        assert (await guest.service.get(second.session.id)).session.state is PairingState.WAITING
        assert first.session.code != second.session.code
        await guest.service.close()

    asyncio.run(scenario())
