"""`SyncEngine` with in-memory ports (no SQLite, no Telegram): attach and bootstrap, flush (hold rule, pacing,
budget, failures), pull (HLC order, idempotency, bounded clocks, malformed and edited messages, epoch floors,
keys grants and removal), clock skew, and snapshots."""

from __future__ import annotations

import asyncio
import hashlib
import json
from datetime import timedelta
from typing import Any

import pytest
from tests.fakes.sync_engine import (
    CRYPTO,
    PEER,
    START,
    VAULT_ID,
    EngineWorld,
    MemoryDeviceRegistry,
    MemorySyncState,
    RecordingApplier,
    RecordingNotifier,
    entity_state,
    hlc_at,
    make_engine_world,
    make_header,
    ops_of,
    purge,
    seal_batch_payload,
    sealed_batch,
    upsert,
)

from bento.application.sync import SyncPolicy
from bento.application.sync.envelope import envelope_epoch
from bento.application.sync.keys import build_keys_message
from bento.application.sync.snapshot import parse_snapshot, snapshot_payload
from bento.domain.devices import Device, DevicePlatform
from bento.domain.security import SealPurpose, VaultKeyring
from bento.domain.sync import MAX_CLOCK_SKEW_MS, SyncBatch, SyncEntity, SyncMessageKind
from bento.domain.sync_codec import b64url_encode
from bento.domain.sync_state import (
    BOOTSTRAP,
    CAPTURE,
    CLOCK_SKEW,
    CURSOR,
    DEVICE_REMOVED,
    EPOCH_FLOOR,
    INITIAL_PUBLISH,
    LAST_PULL_AT,
    LAST_PUSH_AT,
    LAST_SKIPPED,
    LAST_SNAPSHOT_AT,
    OPS_SINCE_SNAPSHOT,
    OWN_BATCHES,
    SKIPPED_MESSAGES,
    SKIPPED_OPS,
    SNAPSHOT_REQUESTED_AT,
)
from bento.domain.vault import SnapshotPointer
from bento.ports.device import new_device
from bento.ports.sync import AssetHoldState

MIB = 1024 * 1024
START_MS = int(START.timestamp() * 1000)
AAD = VAULT_ID.encode("utf-8")


def stored_json(world: EngineWorld, key: str) -> Any:
    raw = world.value(key)
    return None if raw is None else json.loads(raw)


def digest(document: bytes) -> str:
    return b64url_encode(hashlib.sha256(document).digest())


def posted_batch(world: EngineWorld, index: int = -1, keyring: VaultKeyring | None = None) -> SyncBatch:
    kind, envelope = world.transport.posted[index]
    assert kind == SyncMessageKind.BATCH
    return SyncBatch.from_dict(CRYPTO.open_json(keyring or world.keyring, SealPurpose.SYNC, envelope, aad=AAD))


def register(world: EngineWorld, identity: Any, *, name: str = "Laptop") -> None:
    world.devices.items[identity.device_id] = Device(
        id=identity.device_id,
        name=name,
        platform=DevicePlatform.LINUX,
        public_key=b64url_encode(identity.public_key),
        added_at=START,
    )


class CountingCrypto:
    """Real `VaultCrypto` that records every envelope the engine opens."""

    def __init__(self) -> None:
        self.opened: list[bytes] = []

    def open_json(self, keyring: VaultKeyring, purpose: SealPurpose, envelope: bytes, **kwargs: Any) -> Any:
        self.opened.append(bytes(envelope))
        return CRYPTO.open_json(keyring, purpose, envelope, **kwargs)

    def __getattr__(self, name: str) -> Any:
        return getattr(CRYPTO, name)


# Attach, initial publish, bootstrap


def test_prepare_enables_capture_publishes_once_and_bootstraps_until_the_first_pull_reaches_the_tip() -> None:
    world = make_engine_world()
    world.publisher.count = 3

    async def scenario() -> None:
        context = await world.context()
        await world.engine.prepare(context)
        await world.engine.prepare(context)
        assert world.publisher.calls == 1
        assert stored_json(world, CAPTURE) == {"vault_id": VAULT_ID, "device_id": world.device_id}
        assert world.value(INITIAL_PUBLISH) == VAULT_ID
        assert world.value(CURSOR) == "0"
        assert world.value(LAST_SNAPSHOT_AT) == START.isoformat()
        assert stored_json(world, BOOTSTRAP) == {"done": 0, "total": 0}

        await world.engine.pull(context)
        assert world.value(BOOTSTRAP) is None
        assert world.value(LAST_PULL_AT) == START.isoformat()

    asyncio.run(scenario())


def test_attaching_to_another_vault_resets_vault_state_and_drops_the_old_outbox() -> None:
    world = make_engine_world()
    world.state.values.update(
        {
            CAPTURE: json.dumps({"vault_id": "vlt_old", "device_id": world.device_id}),
            INITIAL_PUBLISH: "vlt_old",
            CURSOR: "42",
            SKIPPED_MESSAGES: "3",
            OWN_BATCHES: "[40]",
        }
    )
    world.outbox.add(upsert("fld_old", hlc_at(START_MS)))

    async def scenario() -> None:
        await world.engine.prepare(await world.context())

    asyncio.run(scenario())
    assert world.outbox.cleared == 1 and world.outbox.rows == {}
    assert world.value(SKIPPED_MESSAGES) is None and world.value(OWN_BATCHES) is None
    assert world.value(INITIAL_PUBLISH) == VAULT_ID and world.publisher.calls == 1
    assert world.value(CURSOR) == "0"
    assert stored_json(world, CAPTURE) == {"vault_id": VAULT_ID, "device_id": world.device_id}


def test_a_new_device_identity_on_the_same_vault_keeps_the_vault_state() -> None:
    world = make_engine_world()
    world.state.values.update(
        {
            CAPTURE: json.dumps({"vault_id": VAULT_ID, "device_id": "dev_previous"}),
            INITIAL_PUBLISH: VAULT_ID,
            CURSOR: "5",
        }
    )
    world.outbox.add(upsert("fld_kept", hlc_at(START_MS)))

    async def scenario() -> None:
        await world.engine.prepare(await world.context())

    asyncio.run(scenario())
    assert world.outbox.cleared == 0 and len(world.outbox.rows) == 1
    assert world.publisher.calls == 0
    assert world.value(CURSOR) == "5"
    assert stored_json(world, CAPTURE) == {"vault_id": VAULT_ID, "device_id": world.device_id}


def _snapshot_document(keyring: VaultKeyring, *, vault_id: str = VAULT_ID, covers: int = 7) -> bytes:
    ok = hlc_at(START_MS - 1_000)
    future = hlc_at(START_MS + MAX_CLOCK_SKEW_MS + 1_000)
    payload = snapshot_payload(
        snapshot_id="snap_1",
        device_id=PEER,
        vault_id=vault_id,
        covers_through_message_id=covers,
        created_at=START,
        states=[entity_state("fld_1", {"name": "A", "parent_id": None}, {"name": ok, "parent_id": future})],
        purged=[("asset", "asset_old", ok), ("asset", "asset_future", future)],
    )
    return CRYPTO.seal_json(keyring, SealPurpose.SNAPSHOT, payload, aad=AAD)


def test_bootstrap_applies_the_header_snapshot_drops_clocks_ahead_and_starts_at_its_coverage() -> None:
    world = make_engine_world(with_header=False)
    document = _snapshot_document(world.keyring, covers=7)
    snapshot_id = world.transport.add_document(SyncMessageKind.SNAPSHOT, document)
    pointer = SnapshotPointer(
        message_id=snapshot_id, covers_through_message_id=9, created_at=START, sha256=digest(document)
    )
    world.publish_header(make_header(world.keyring, snapshot=pointer))

    async def scenario() -> None:
        await world.engine.prepare(await world.context())

    asyncio.run(scenario())
    [(states, purged, source)] = world.applier.snapshots
    assert source == PEER
    assert [(state.entity_id, state.fields, state.clocks) for state in states] == [
        ("fld_1", {"name": "A"}, {"name": hlc_at(START_MS - 1_000)})
    ]
    assert purged == (("asset", "asset_old", hlc_at(START_MS - 1_000)),)
    assert world.value(SKIPPED_OPS) == "2"
    # The pointer and the snapshot disagree: the lower coverage wins, and the floor follows it.
    assert world.value(CURSOR) == "7"
    assert stored_json(world, EPOCH_FLOOR) == {"epoch": 1, "message_id": 7}
    assert stored_json(world, BOOTSTRAP) == {"done": 1, "total": 1}
    assert world.value(LAST_SNAPSHOT_AT) == START.isoformat()


@pytest.mark.parametrize(
    ("case", "reason"),
    [("no_digest", "snapshot_sha256_missing"), ("wrong_digest", "snapshot_sha256"), ("other_vault", "snapshot")],
)
def test_an_untrusted_snapshot_is_skipped_once_and_the_device_replays_the_channel(case: str, reason: str) -> None:
    world = make_engine_world(with_header=False)
    document = _snapshot_document(world.keyring, vault_id="vlt_other" if case == "other_vault" else VAULT_ID)
    snapshot_id = world.transport.add_document(SyncMessageKind.SNAPSHOT, document)
    sha = {"no_digest": None, "wrong_digest": "A" * 43, "other_vault": digest(document)}[case]
    pointer = SnapshotPointer(message_id=snapshot_id, covers_through_message_id=9, created_at=START, sha256=sha)
    world.publish_header(make_header(world.keyring, snapshot=pointer))

    async def scenario() -> None:
        await world.engine.prepare(await world.context())

    asyncio.run(scenario())
    assert world.applier.snapshots == []
    assert world.value(CURSOR) == "0"
    assert world.value(EPOCH_FLOOR) is None
    assert world.value(SKIPPED_MESSAGES) == "1"
    skipped = stored_json(world, LAST_SKIPPED)
    assert (skipped["message_id"], skipped["kind"], skipped["reason"]) == (snapshot_id, "snapshot", reason)
    if case == "no_digest":
        assert world.transport.downloads == []


# Flush


def test_flush_is_due_by_age_count_or_size() -> None:
    async def due(world: EngineWorld) -> bool:
        return await world.engine.flush_due()

    world = make_engine_world()
    assert asyncio.run(due(world)) is False
    world.outbox.add(upsert("fld_1", hlc_at(START_MS)))
    assert asyncio.run(due(world)) is False
    world.clock.advance(3)
    assert asyncio.run(due(world)) is True

    by_count = make_engine_world(policy=SyncPolicy(max_batch_ops=2))
    by_count.outbox.add(upsert("fld_1", hlc_at(START_MS)))
    by_count.outbox.add(upsert("fld_2", hlc_at(START_MS)))
    assert asyncio.run(due(by_count)) is True

    by_size = make_engine_world(policy=SyncPolicy(max_batch_bytes=64))
    by_size.outbox.add(upsert("fld_1", hlc_at(START_MS)), size_bytes=64)
    assert asyncio.run(due(by_size)) is True


def test_flush_seals_one_batch_and_removes_outbox_rows_only_after_telegram_confirms() -> None:
    world = make_engine_world()
    first = upsert("fld_1", hlc_at(START_MS, device="dev_x"), device="dev_x")
    second = upsert("fld_2", hlc_at(START_MS, 1, device="dev_x"), device="dev_x")
    world.outbox.add(first)
    world.outbox.add(second)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        assert await world.engine.flush(context) == 0  # not due yet
        world.transport.fail_posts = 1
        with pytest.raises(ConnectionError):
            await world.engine.flush(context, force=True)
        assert world.outbox.seqs == [1, 2] and world.value(OWN_BATCHES) is None

        assert await world.engine.flush(context, force=True) == 2

    asyncio.run(scenario())
    batch = posted_batch(world)
    assert batch.device_id == world.device_id
    assert batch.ops == (first, second)
    assert world.outbox.rows == {}
    [message_id] = stored_json(world, OWN_BATCHES)
    assert world.transport.messages[message_id].ref.kind == SyncMessageKind.BATCH
    assert world.value(OPS_SINCE_SNAPSHOT) == "2"
    assert world.value(LAST_PUSH_AT) == START.isoformat()


def test_own_batches_are_pulled_without_being_applied_and_leave_the_own_list() -> None:
    crypto = CountingCrypto()
    world = make_engine_world(crypto=crypto)
    world.outbox.add(upsert("fld_1", hlc_at(START_MS)))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        await world.engine.flush(context, force=True)
        await world.engine.pull(context)

    asyncio.run(scenario())
    [(_, envelope)] = world.transport.posted
    assert world.applier.batches == []
    assert envelope not in crypto.opened  # own batches are never decrypted
    assert stored_json(world, OWN_BATCHES) == []
    assert world.value(CURSOR) == str(max(world.transport.messages))


def test_held_ops_wait_for_the_remote_original_and_follow_its_blob_op() -> None:
    world = make_engine_world()
    world.holds.states["asset_l"] = AssetHoldState.LOCAL
    world.outbox.add(upsert("asset_l", hlc_at(START_MS), {"filename": "a.jpg"}, entity=SyncEntity.ASSET))
    world.outbox.add(upsert("asset_gone", hlc_at(START_MS), {"filename": "b.jpg"}, entity=SyncEntity.ASSET))
    world.outbox.add(upsert("fld_1", hlc_at(START_MS)))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        assert await world.engine.flush(context, force=True) == 1
        assert [op.entity_id for op in posted_batch(world).ops] == ["fld_1"]
        # The asset is held, the op of a purged asset is dropped.
        assert world.outbox.seqs == [1]
        assert await world.engine.flush_due() is False
        world.monotonic.value += world.engine.policy.held_recheck_seconds
        assert await world.engine.flush_due() is True

        world.holds.states["asset_l"] = AssetHoldState.REMOTE
        world.outbox.add(
            upsert("blob_l", hlc_at(START_MS, 1), {"asset_id": "asset_l", "kind": "original"}, entity=SyncEntity.BLOB)
        )
        assert await world.engine.flush(context, force=True) == 2

    asyncio.run(scenario())
    assert [op.entity_id for op in posted_batch(world).ops] == ["blob_l", "asset_l"]
    assert world.outbox.rows == {}


def test_purges_are_never_held() -> None:
    world = make_engine_world()
    world.holds.states["asset_l"] = AssetHoldState.LOCAL
    world.outbox.add(purge("asset_l", hlc_at(START_MS), entity=SyncEntity.ASSET))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        assert await world.engine.flush(context, force=True) == 1

    asyncio.run(scenario())
    assert [op.entity_id for op in posted_batch(world).ops] == ["asset_l"]


def test_oversized_ops_are_dropped_unpublished() -> None:
    world = make_engine_world()
    world.outbox.add(upsert("fld_huge", hlc_at(START_MS)), size_bytes=5 * MIB)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        assert await world.engine.flush(context, force=True) == 0

    asyncio.run(scenario())
    assert world.transport.posted == [] and world.outbox.rows == {}


def test_posts_share_the_channel_budget_through_the_injected_sleep() -> None:
    world = make_engine_world(policy=SyncPolicy(max_batch_ops=1, post_interval_seconds=2.0))
    world.outbox.add(upsert("fld_1", hlc_at(START_MS)))
    world.outbox.add(upsert("fld_2", hlc_at(START_MS, 1)))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        assert await world.engine.flush(context, force=True) == 2

    asyncio.run(scenario())
    assert world.monotonic.sleeps == [2.0]
    assert len(world.transport.posted) == 2


def test_a_flush_budget_stops_after_the_round_that_crosses_it_and_the_rest_stays_due() -> None:
    world = make_engine_world(policy=SyncPolicy(max_batch_ops=1, post_interval_seconds=2.0))
    for index in range(3):
        world.outbox.add(upsert(f"fld_{index}", hlc_at(START_MS, index)))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        assert await world.engine.flush(context, force=True, budget_seconds=1.0) == 2
        assert world.outbox.seqs == [3]
        assert await world.engine.flush(context, force=True) == 1

    asyncio.run(scenario())
    assert world.outbox.rows == {}


def test_a_rotation_by_another_process_is_never_sealed_over_with_the_old_epoch() -> None:
    world = make_engine_world()
    world.outbox.add(upsert("fld_1", hlc_at(START_MS)))

    async def scenario() -> None:
        stale = await world.engine.prepare(await world.context())
        await world.vault.update_keyring(CRYPTO.rotate_keyring(world.keyring))
        assert await world.engine.flush(stale, force=True) == 1

    asyncio.run(scenario())
    assert envelope_epoch(world.transport.posted[-1][1]) == 2


# Pull


def test_pull_applies_ops_in_hlc_order_with_sender_and_date_and_ignores_redelivered_batches() -> None:
    world = make_engine_world()

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        document = sealed_batch(
            world.keyring,
            upsert("fld_b", hlc_at(START_MS, 0, device="dev_b")),
            upsert("fld_a", hlc_at(START_MS, 0, device="dev_a")),
            upsert("fld_z", hlc_at(START_MS - 1, 5, device="dev_z")),
        )
        first = world.transport.add_document(SyncMessageKind.BATCH, document)
        _, result = await world.engine.pull(context)
        assert (result.applied_batches, result.applied_fields) == (1, 3)
        [applied] = world.applier.batches
        assert [op.entity_id for op in applied.operations] == ["fld_z", "fld_a", "fld_b"]
        assert (applied.message_id, applied.sender, applied.sent_at) == (first, PEER, START)
        assert world.value(OPS_SINCE_SNAPSHOT) == "3"

        # The same batch again (a re-post or a replay after a crash) changes nothing but the cursor.
        again = world.transport.add_document(SyncMessageKind.BATCH, document)
        _, result = await world.engine.pull(context)
        assert (result.messages, result.applied_batches) == (1, 0)
        assert len(world.applier.batches) == 1
        assert world.value(CURSOR) == str(again)

        _, result = await world.engine.pull(context)
        assert result.messages == 0

    asyncio.run(scenario())


def test_pull_pages_through_the_channel() -> None:
    world = make_engine_world(policy=SyncPolicy(list_page_size=2))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        for index in range(5):
            world.post_peer_batch(upsert(f"fld_{index}", hlc_at(START_MS, index)))
        _, result = await world.engine.pull(context)
        assert result.applied_batches == 5

    asyncio.run(scenario())
    assert ops_of(world.applier.batches) == [f"fld_{index}" for index in range(5)]
    assert world.value(CURSOR) == str(max(world.transport.messages))


def test_remote_clocks_are_bounded_by_the_message_date_and_the_local_clock() -> None:
    world = make_engine_world()
    limit = START_MS + MAX_CLOCK_SKEW_MS

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        world.post_peer_batch(upsert("fld_edge", hlc_at(limit)), upsert("fld_ahead", hlc_at(limit + 1)))
        # Dated 10 minutes ago: an op stamped "now" claims a time 5 minutes past its own message.
        world.post_peer_batch(upsert("fld_late", hlc_at(START_MS)), created_at=START - timedelta(minutes=10))
        await world.engine.pull(context)

    asyncio.run(scenario())
    assert ops_of(world.applier.batches) == ["fld_edge"]
    assert world.value(SKIPPED_OPS) == "2"
    assert world.value(SKIPPED_MESSAGES) is None


@pytest.mark.xfail(
    strict=True,
    reason="Contract (telegram-first.md § Bounded remote clocks): an op with a malformed HLC is skipped and counted "
    "in skipped_ops while the rest of its batch applies. SyncOperation rejects the HLC while parsing the batch, so "
    "the engine passes over the whole batch (skipped_messages, reason validation_failed).",
)
def test_an_op_with_a_malformed_clock_is_skipped_alone() -> None:
    world = make_engine_world()
    payload = SyncBatch(
        batch_id="batch_mixed",
        device_id=PEER,
        ops=(upsert("fld_good", hlc_at(START_MS)), upsert("fld_bad", hlc_at(START_MS, 1))),
    ).to_dict()
    payload["ops"][1]["hlc"] = "not-a-clock"

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        world.transport.add_document(SyncMessageKind.BATCH, seal_batch_payload(world.keyring, payload))
        await world.engine.pull(context)

    asyncio.run(scenario())
    assert ops_of(world.applier.batches) == ["fld_good"]
    assert world.value(SKIPPED_OPS) == "1"


def _bad_message(world: EngineWorld, case: str) -> tuple[int, str, str]:
    op = upsert("fld_bad", hlc_at(START_MS))
    transport = world.transport
    if case == "edited_batch":
        return world.post_peer_batch(op, edited=True), "batch", "edited"
    if case == "listed_too_large":
        return world.post_peer_batch(op, size_bytes=5_000), "batch", "too_large"
    if case == "larger_than_listed":
        return transport.add_document(SyncMessageKind.BATCH, b"x" * 5_000, size_bytes=10), "batch", "too_large"
    if case == "not_an_envelope":
        return transport.add_document(SyncMessageKind.BATCH, b"garbage"), "batch", "envelope"
    if case == "foreign_key":
        foreign = CRYPTO.generate_keyring(VAULT_ID)
        return world.post_peer_batch(op, keyring=foreign), "batch", "envelope"
    if case == "not_a_batch":
        document = seal_batch_payload(world.keyring, {"bento": "nope"})
        return transport.add_document(SyncMessageKind.BATCH, document), "batch", "validation_failed"
    if case == "unknown_entity":
        # Unknown fields are dropped (forward compatibility); an unknown entity kind still invalidates the batch.
        payload = SyncBatch(batch_id="b", device_id=PEER, ops=(op,)).to_dict()
        payload["ops"][0]["entity"] = "gadget"
        document = seal_batch_payload(world.keyring, payload)
        return transport.add_document(SyncMessageKind.BATCH, document), "batch", "validation_failed"
    if case == "garbage_keys":
        return transport.add_document(SyncMessageKind.KEYS, b"{}"), "keys", "invalid_keys"
    if case == "edited_header":
        header_id = transport.add_text(SyncMessageKind.HEADER, make_header(world.keyring).to_json(), edited=True)
        return header_id, "header", "edited"
    raise AssertionError(case)


@pytest.mark.parametrize(
    "case",
    [
        "edited_batch",
        "listed_too_large",
        "larger_than_listed",
        "not_an_envelope",
        "foreign_key",
        "not_a_batch",
        "unknown_entity",
        "garbage_keys",
        "edited_header",
    ],
)
def test_invalid_messages_are_counted_and_passed_over_without_stopping_the_cursor(case: str) -> None:
    world = make_engine_world(policy=SyncPolicy(max_batch_document_bytes=4_096))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        message_id, kind, reason = _bad_message(world, case)
        good = world.post_peer_batch(upsert("fld_ok", hlc_at(START_MS)))
        await world.engine.pull(context)
        assert world.value(SKIPPED_MESSAGES) == "1"
        skipped = stored_json(world, LAST_SKIPPED)
        assert (skipped["message_id"], skipped["kind"], skipped["reason"]) == (message_id, kind, reason)
        assert world.value(CURSOR) == str(good)
        if case in {"edited_batch", "listed_too_large", "larger_than_listed"}:
            assert message_id not in world.transport.downloads

    asyncio.run(scenario())
    assert ops_of(world.applier.batches) == ["fld_ok"]


def test_snapshot_and_pairing_messages_are_passed_over_silently() -> None:
    world = make_engine_world()

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        world.transport.add_document(SyncMessageKind.SNAPSHOT, b"not read by the pull")
        last = world.transport.add_text(SyncMessageKind.PAIRING, '{"bento": "pair_request"}')
        await world.engine.pull(context)
        assert world.value(CURSOR) == str(last)

    asyncio.run(scenario())
    assert world.transport.downloads == []
    assert world.value(SKIPPED_MESSAGES) is None


def test_batches_sealed_below_the_epoch_floor_are_rejected_from_their_prefix() -> None:
    old = CRYPTO.generate_keyring(VAULT_ID)
    rotated = CRYPTO.rotate_keyring(old)
    crypto = CountingCrypto()
    world = make_engine_world(keyring=rotated, with_header=False, crypto=crypto)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        world.post_peer_batch(upsert("fld_before", hlc_at(START_MS)), keyring=old)
        header = world.publish_header(make_header(rotated))
        stale = world.post_peer_batch(upsert("fld_stale", hlc_at(START_MS, 1)), keyring=old)
        world.post_peer_batch(upsert("fld_current", hlc_at(START_MS, 2)))
        await world.engine.pull(context)
        assert stored_json(world, EPOCH_FLOOR) == {"epoch": 2, "message_id": header}
        skipped = stored_json(world, LAST_SKIPPED)
        assert (skipped["message_id"], skipped["reason"]) == (stale, "below_epoch_floor")
        assert world.transport.messages[stale].document not in crypto.opened

    asyncio.run(scenario())
    assert ops_of(world.applier.batches) == ["fld_before", "fld_current"]


def test_own_batches_below_the_floor_are_queued_again_and_unlisted_own_batches_are_not_applied() -> None:
    old = CRYPTO.generate_keyring(VAULT_ID)
    rotated = CRYPTO.rotate_keyring(old)
    world = make_engine_world(keyring=rotated, with_header=False)
    requeued = upsert("fld_mine", hlc_at(START_MS, device="dev_x"), device="dev_x")

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        world.publish_header(make_header(rotated))
        own = world.post_peer_batch(requeued, device=world.device_id, keyring=old)
        world.post_peer_batch(upsert("fld_echo", hlc_at(START_MS, 1)), device=world.device_id)
        world.state.values[OWN_BATCHES] = json.dumps([own])
        await world.engine.pull(context)

    asyncio.run(scenario())
    assert world.outbox.recorded == [requeued]
    assert world.applier.batches == []
    assert stored_json(world, OWN_BATCHES) == []
    assert world.value(SKIPPED_MESSAGES) is None


def test_headers_raise_the_floor_and_reset_the_snapshot_counter_only_when_valid_newer_and_not_in_the_future() -> None:
    world = make_engine_world()

    def pointer(created_at: Any) -> SnapshotPointer:
        return SnapshotPointer(message_id=999, covers_through_message_id=0, created_at=created_at, sha256="A" * 43)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        await world.engine.pull(context)
        world.state.values[OPS_SINCE_SNAPSHOT] = "50"
        world.clock.advance(60)

        forged = CRYPTO.generate_keyring(VAULT_ID)
        world.publish_header(make_header(forged, snapshot=pointer(START + timedelta(seconds=30))))
        world.publish_header(make_header(world.keyring, snapshot=pointer(world.clock.now() + timedelta(minutes=10))))
        await world.engine.pull(context)
        assert world.value(OPS_SINCE_SNAPSHOT) == "50"
        assert world.value(LAST_SNAPSHOT_AT) == START.isoformat()

        world.publish_header(make_header(world.keyring, snapshot=pointer(START + timedelta(seconds=30))))
        await world.engine.pull(context)
        assert world.value(OPS_SINCE_SNAPSHOT) == "0"
        assert world.value(LAST_SNAPSHOT_AT) == (START + timedelta(seconds=30)).isoformat()

    asyncio.run(scenario())
    # Every valid header was at epoch 1: the floor stays at the first one.
    assert stored_json(world, EPOCH_FLOOR) == {"epoch": 1, "message_id": 1}


# Keys messages


def test_a_keys_grant_from_a_registered_device_rotates_the_keyring_and_raises_the_floor() -> None:
    world = make_engine_world()
    sender = CRYPTO.generate_device_identity()
    register(world, sender)
    rotated = CRYPTO.rotate_keyring(world.keyring)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        document = build_keys_message(
            CRYPTO, sender, rotated, {world.device_id: world.identity.public_key, sender.device_id: sender.public_key}
        )
        keys_id = world.transport.add_document(SyncMessageKind.KEYS, document)
        rekeyed, _ = await world.engine.pull(context)
        assert rekeyed.keyring.current_epoch == 2
        assert world.vault.keyring == rekeyed.keyring
        assert stored_json(world, EPOCH_FLOOR) == {"epoch": 2, "message_id": keys_id}

    asyncio.run(scenario())


def test_a_keys_grant_from_an_unknown_sender_is_rejected_and_never_raises_the_floor() -> None:
    world = make_engine_world()
    stranger = CRYPTO.generate_device_identity()
    rotated = CRYPTO.rotate_keyring(world.keyring)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        document = build_keys_message(CRYPTO, stranger, rotated, {world.device_id: world.identity.public_key})
        keys_id = world.transport.add_document(SyncMessageKind.KEYS, document)
        context, result = await world.engine.pull(context)
        assert not result.device_removed
        assert context.keyring.current_epoch == 1
        skipped = stored_json(world, LAST_SKIPPED)
        assert (skipped["message_id"], skipped["kind"], skipped["reason"]) == (keys_id, "keys", "keys_sender_unknown")
        assert world.value(CURSOR) == str(keys_id)

    asyncio.run(scenario())
    assert world.vault.keyring_updates == []
    assert stored_json(world, EPOCH_FLOOR) == {"epoch": 1, "message_id": 1}


def test_keys_messages_of_another_vault_are_ignored() -> None:
    world = make_engine_world()
    sender = CRYPTO.generate_device_identity()
    register(world, sender)
    other = CRYPTO.rotate_keyring(CRYPTO.generate_keyring("vlt_other"))

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        document = build_keys_message(CRYPTO, sender, other, {sender.device_id: sender.public_key})
        world.transport.add_document(SyncMessageKind.KEYS, document)
        _, result = await world.engine.pull(context)
        assert not result.device_removed

    asyncio.run(scenario())
    assert world.value(DEVICE_REMOVED) is None and world.value(SKIPPED_MESSAGES) is None
    assert world.vault.keyring_updates == []


def test_a_rotation_that_leaves_this_device_out_stops_sync_right_before_it() -> None:
    world = make_engine_world()
    sender = CRYPTO.generate_device_identity()
    register(world, sender)
    rotated = CRYPTO.rotate_keyring(world.keyring)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        before = world.post_peer_batch(upsert("fld_before", hlc_at(START_MS)))
        document = build_keys_message(CRYPTO, sender, rotated, {sender.device_id: sender.public_key})
        keys_id = world.transport.add_document(SyncMessageKind.KEYS, document)
        world.post_peer_batch(upsert("fld_after", hlc_at(START_MS, 1)))
        _, result = await world.engine.pull(context)
        assert result.device_removed
        assert world.value(CURSOR) == str(before)
        removed = stored_json(world, DEVICE_REMOVED)
        assert {key: removed[key] for key in ("device_id", "epoch", "message_id", "by")} == {
            "device_id": world.device_id,
            "epoch": 2,
            "message_id": keys_id,
            "by": sender.device_id,
        }
        assert world.vault.forgot_keys == 1

        # Paused from now on: nothing is pulled, flushed, or snapshotted.
        _, again = await world.engine.pull(context)
        assert again.device_removed and again.messages == 0
        world.outbox.add(upsert("fld_local", hlc_at(START_MS, 2)))
        assert await world.engine.flush(context, force=True) == 0
        assert await world.engine.maybe_snapshot(context, force=True) is False

    asyncio.run(scenario())
    assert ops_of(world.applier.batches) == ["fld_before"]
    assert world.transport.posted == []


def test_a_removed_device_does_not_bootstrap_on_prepare() -> None:
    world = make_engine_world()
    world.state.values[DEVICE_REMOVED] = json.dumps({"device_id": world.device_id})

    async def scenario() -> None:
        await world.engine.prepare(await world.context())

    asyncio.run(scenario())
    assert world.value(CURSOR) is None and world.value(BOOTSTRAP) is None


def test_devices_a_pull_introduces_are_announced_once() -> None:
    class IntroducingApplier(RecordingApplier):
        def __init__(self, state: MemorySyncState, devices: MemoryDeviceRegistry) -> None:
            super().__init__(state)
            self.devices = devices

        async def apply_batch(self, batch_id: str, message_id: int, operations: Any, **kwargs: Any) -> int:
            await self.devices.save(
                Device(
                    id="dev_new",
                    name="Phone",
                    platform=DevicePlatform.ANDROID,
                    public_key="key",
                    added_at=START,
                    introduced_by=kwargs.get("sender"),
                    first_seen_at=START,
                )
            )
            return await super().apply_batch(batch_id, message_id, operations, **kwargs)

    notifier = RecordingNotifier()
    world = make_engine_world(notifier=notifier, applier_factory=IntroducingApplier)
    world.devices.items["dev_known"] = Device(
        id="dev_known",
        name="Old",
        platform=DevicePlatform.LINUX,
        public_key="key",
        added_at=START,
        introduced_by=PEER,
    )

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        world.post_peer_batch(upsert("fld_1", hlc_at(START_MS)))
        await world.engine.pull(context)
        world.post_peer_batch(upsert("fld_2", hlc_at(START_MS, 1)))
        await world.engine.pull(context)

    asyncio.run(scenario())
    assert notifier.events == [new_device("dev_new", name="Phone")]


# Clock skew


def test_own_posts_measure_the_clock_against_telegram_and_a_good_post_clears_it() -> None:
    world = make_engine_world()

    async def post(offset: timedelta) -> int:
        world.transport.date_offset = offset
        world.outbox.add(upsert(f"fld_{len(world.transport.posted)}", hlc_at(START_MS)))
        await world.engine.flush(await world.context(), force=True)
        return max(world.transport.messages)

    async def scenario() -> None:
        await world.engine.prepare(await world.context())
        first = await post(timedelta(minutes=-10))
        assert stored_json(world, CLOCK_SKEW)["skew_ms"] == 600_000
        assert stored_json(world, CLOCK_SKEW)["message_id"] == first
        # Within a minute of the stored value: not rewritten.
        await post(timedelta(minutes=-10, seconds=-30))
        assert stored_json(world, CLOCK_SKEW) == {
            "skew_ms": 600_000,
            "message_id": first,
            "at": START.isoformat(),
        }
        await post(timedelta(0))
        assert world.value(CLOCK_SKEW) is None

    asyncio.run(scenario())


def test_listed_messages_prove_a_clock_behind_and_clear_an_ahead_flag() -> None:
    world = make_engine_world()

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        world.post_peer_batch(upsert("fld_1", hlc_at(START_MS)), created_at=START + timedelta(minutes=10))
        await world.engine.pull(context)
        assert stored_json(world, CLOCK_SKEW)["skew_ms"] == -600_000
        assert stored_json(world, CLOCK_SKEW)["message_id"] is None

        # A recent message does not prove a clock behind is fixed; only an own post does.
        world.clock.advance(600)
        world.post_peer_batch(upsert("fld_2", hlc_at(START_MS, 1)))
        await world.engine.pull(context)
        assert stored_json(world, CLOCK_SKEW)["skew_ms"] == -600_000

        world.state.values[CLOCK_SKEW] = json.dumps({"skew_ms": 600_000, "message_id": 1, "at": START.isoformat()})
        world.post_peer_batch(upsert("fld_3", hlc_at(START_MS, 2)))
        await world.engine.pull(context)
        assert world.value(CLOCK_SKEW) is None

    asyncio.run(scenario())


# Snapshots


def test_snapshots_are_due_on_request_op_count_or_age_with_pending_ops() -> None:
    world = make_engine_world(policy=SyncPolicy(snapshot_after_ops=10, snapshot_interval=timedelta(hours=24)))

    def due() -> bool:
        return asyncio.run(world.engine.snapshot_due())

    world.state.values[LAST_SNAPSHOT_AT] = START.isoformat()
    world.state.values[OPS_SINCE_SNAPSHOT] = "0"
    world.clock.advance(48 * 3600)
    assert due() is False
    world.state.values[OPS_SINCE_SNAPSHOT] = "1"
    assert due() is True
    world.state.values[LAST_SNAPSHOT_AT] = world.clock.now().isoformat()
    assert due() is False
    world.state.values[OPS_SINCE_SNAPSHOT] = "10"
    assert due() is True
    world.state.values[OPS_SINCE_SNAPSHOT] = "0"
    asyncio.run(world.engine.request_snapshot())
    assert due() is True


def test_a_snapshot_needs_a_caught_up_device_and_an_empty_outbox_and_updates_the_header() -> None:
    world = make_engine_world()
    world.snapshots.states = [entity_state("fld_1", {"name": "A"}, {"name": hlc_at(START_MS)})]
    world.snapshots.purge_records = (("asset", "asset_gone", hlc_at(START_MS)),)

    async def scenario() -> None:
        context = await world.engine.prepare(await world.context())
        await world.engine.request_snapshot()
        assert await world.engine.maybe_snapshot(context) is False  # not caught up yet
        await world.engine.pull(context)
        world.outbox.add(upsert("fld_pending", hlc_at(START_MS)))
        assert await world.engine.maybe_snapshot(context) is False  # local ops not published yet
        world.outbox.rows.clear()

        assert await world.engine.maybe_snapshot(context) is True
        assert await world.engine.maybe_snapshot(context, force=True) is False  # must catch up again

        header = await world.vault.read_header()
        assert header is not None and header.snapshot is not None
        document = world.transport.messages[header.snapshot.message_id].document
        assert document is not None
        assert header.snapshot.sha256 == digest(document)
        assert header.snapshot.covers_through_message_id == int(world.value(CURSOR) or 0)
        snapshot = parse_snapshot(CRYPTO.open_json(world.keyring, SealPurpose.SNAPSHOT, document, aad=AAD))
        assert snapshot.device_id == world.device_id
        assert snapshot.covers_through_message_id == header.snapshot.covers_through_message_id
        assert [state.entity_id for state in snapshot.states] == ["fld_1"]
        assert snapshot.purged == (("asset", "asset_gone", hlc_at(START_MS)),)

    asyncio.run(scenario())
    assert world.value(SNAPSHOT_REQUESTED_AT) is None
    assert world.value(OPS_SINCE_SNAPSHOT) == "0"
    assert world.value(LAST_SNAPSHOT_AT) == START.isoformat()
