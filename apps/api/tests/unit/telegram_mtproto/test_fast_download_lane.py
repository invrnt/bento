from __future__ import annotations

import asyncio
from pathlib import Path

from telethon import utils
from tests.unit.telegram_mtproto.fake_telethon import FakeTelethonClient, bento_channel, make_session

from bento.adapters.telegram_mtproto.parts import MtprotoRemotePartStore
from bento.domain.telegram import RemotePart
from bento.domain.vault import CHANNEL_TITLES, VaultChannelRole, VaultLayout, channel_about
from bento.infrastructure.mtproto.transfer import TransferLimits


def test_thumbnail_lane_is_independent_of_heavy_download_lane() -> None:
    async def scenario() -> None:
        limits = TransferLimits(parallel_transfers=1)
        entered = 0
        all_three = asyncio.Event()

        async def fast_worker() -> None:
            nonlocal entered
            async with limits.thumbnail_slot():
                entered += 1
                if entered == 3:
                    all_three.set()
                await asyncio.wait_for(all_three.wait(), timeout=1.0)

        # Hold the single heavy download slot while 3 thumbnails run concurrently on the fast lane.
        async with limits.download_slot():
            await asyncio.gather(*(fast_worker() for _ in range(3)))
        assert entered == 3

    asyncio.run(scenario())


def test_fast_lane_coalesces_concurrent_get_messages_and_caches_documents(tmp_path: Path) -> None:
    async def scenario() -> None:
        client = FakeTelethonClient("1signed-in")
        session, _ = make_session(client, transfers=TransferLimits(parallel_transfers=1))
        ids = {}
        for role in VaultChannelRole:
            channel = bento_channel(client, CHANNEL_TITLES[role.value], channel_about(role, "vlt_fast"))
            ids[role] = utils.get_peer_id(channel.entity)
        layout = VaultLayout(
            "vlt_fast", ids[VaultChannelRole.FILES], ids[VaultChannelRole.SYNC], ids[VaultChannelRole.INBOX]
        )
        parts_store = MtprotoRemotePartStore(session, coalesce_seconds=0.02)  # type: ignore[arg-type]

        uploaded: list[RemotePart] = []
        for idx in range(5):
            src = tmp_path / f"thumb-{idx}.bin"
            src.write_bytes(f"thumb-bytes-{idx}".encode() * 10)
            uploaded.append(await parts_store.upload_part(layout, src, filename=f"t{idx}.bpart"))

        client.calls.clear()
        await asyncio.gather(
            *(
                parts_store.download_part(part, tmp_path / f"out-{idx}.bin", fast_lane=True)
                for idx, part in enumerate(uploaded)
            )
        )
        get_msg_calls = [args["ids"] for name, args in client.calls if name == "get_messages"]
        assert len(get_msg_calls) == 1
        assert isinstance(get_msg_calls[0], list) and len(get_msg_calls[0]) == 5

        # Second download of the same parts uses the in-memory document cache: zero get_messages calls.
        client.calls.clear()
        await parts_store.download_part(uploaded[0], tmp_path / "out-again.bin", fast_lane=True)
        assert [name for name, _ in client.calls if name == "get_messages"] == []

    asyncio.run(scenario())
