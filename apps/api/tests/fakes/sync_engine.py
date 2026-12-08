"""In-memory doubles of every port `SyncEngine` uses, for application-level unit tests (no SQLite, no Telegram).

Sealing uses the real `VaultCrypto` (pure crypto, no IO) so envelopes, epochs, and header MACs behave as in
production; everything else (Sync channel, outbox, sync_state, applier, holds, clocks) lives in memory.
"""

from __future__ import annotations

import uuid
from collections.abc import AsyncIterator, Callable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from datetime import UTC, datetime, timedelta
from typing import Any

from bento.adapters.security import VaultCrypto
from bento.application.sync import SyncEngine, SyncPolicy
from bento.domain.account import TelegramAccount
from bento.domain.devices import Device
from bento.domain.errors import IntegrityError, ValidationFailedError
from bento.domain.security import DeviceIdentity, RecoveryWrap, SealPurpose, VaultKeyring
from bento.domain.sync import (
    SYNC_MESSAGE_EDITED,
    SyncBatch,
    SyncEntity,
    SyncMessageKind,
    SyncMessageRef,
    SyncOperation,
    SyncOpKind,
)
from bento.domain.vault import SnapshotPointer, VaultHeader, VaultLayout, VaultState, VaultStatus, canonical_json
from bento.ports.sync import AssetHoldState, EntityState, OutboxBacklog, OutboxEntry
from bento.ports.vault import VaultContext

CRYPTO = VaultCrypto()
VAULT_ID = "vlt_engine"
LAYOUT = VaultLayout(vault_id=VAULT_ID, files_channel_id=-1001, sync_channel_id=-1002, inbox_channel_id=-1003)
ACCOUNT = TelegramAccount(user_id=1, display_name="Ana")
START = datetime(2026, 3, 1, 12, 0, tzinfo=UTC)
PEER = "dev_peer"


class MutableClock:
    """`ClockPort` whose time only moves when a test says so."""

    def __init__(self, current: datetime = START) -> None:
        self.current = current

    def now(self) -> datetime:
        return self.current

    def now_ms(self) -> int:
        return int(self.current.timestamp() * 1000)

    def advance(self, seconds: float) -> None:
        self.current += timedelta(seconds=seconds)


class FakeMonotonic:
    """Monotonic clock plus the `sleep` the engine paces with: sleeping advances time instead of waiting."""

    def __init__(self) -> None:
        self.value = 1_000.0
        self.sleeps: list[float] = []

    def __call__(self) -> float:
        return self.value

    async def sleep(self, seconds: float) -> None:
        self.sleeps.append(seconds)
        self.value += seconds


@dataclass
class StoredMessage:
    ref: SyncMessageRef
    document: bytes | None


class MemorySyncTransport:
    """The Sync channel of `VaultTransportPort`: ids ascend, dates come from the test clock plus `date_offset`."""

    def __init__(self, clock: MutableClock) -> None:
        self.clock = clock
        self.messages: dict[int, StoredMessage] = {}
        self.next_id = 1
        self.header_id: int | None = None
        self.date_offset = timedelta(0)
        """How far Telegram's clock runs ahead of the device's (negative: the device runs ahead)."""
        self.fail_posts = 0
        """The next `fail_posts` posts raise `ConnectionError` (a transient network failure)."""
        self.downloads: list[int] = []
        self.posted: list[tuple[SyncMessageKind, bytes]] = []

    def _add(
        self,
        kind: SyncMessageKind,
        document: bytes | None,
        *,
        text: str | None = None,
        edited: bool = False,
        created_at: datetime | None = None,
        size_bytes: int | None = None,
    ) -> int:
        message_id = self.next_id
        self.next_id += 1
        ref = SyncMessageRef(
            message_id=message_id,
            kind=kind,
            filename=f"{uuid.uuid4()}{kind.suffix}" if document is not None else "",
            size_bytes=len(document or b"") if size_bytes is None else size_bytes,
            created_at=created_at or (self.clock.now() + self.date_offset),
            text=text,
            edited=edited,
        )
        self.messages[message_id] = StoredMessage(ref=ref, document=document)
        return message_id

    def add_document(
        self,
        kind: SyncMessageKind,
        document: bytes,
        *,
        edited: bool = False,
        created_at: datetime | None = None,
        size_bytes: int | None = None,
    ) -> int:
        """A message another device (or an attacker with channel access) posted."""
        return self._add(kind, document, edited=edited, created_at=created_at, size_bytes=size_bytes)

    def add_text(self, kind: SyncMessageKind, text: str, *, edited: bool = False) -> int:
        return self._add(kind, None, text=text, edited=edited)

    def edit(self, message_id: int, document: bytes | None = None) -> None:
        stored = self.messages[message_id]
        stored.ref = replace(stored.ref, edited=True)
        if document is not None:
            stored.document = document

    # VaultTransportPort (the parts the engine and the vault double use)

    async def read_header_text(self, layout: VaultLayout) -> str | None:
        del layout
        if self.header_id is None:
            return None
        stored = self.messages[self.header_id]
        return None if stored.ref.edited else stored.ref.text

    async def publish_header_text(self, layout: VaultLayout, text: str) -> int:
        del layout
        self.header_id = self._add(SyncMessageKind.HEADER, None, text=text)
        return self.header_id

    async def post_sync_document(self, layout: VaultLayout, kind: SyncMessageKind, payload: bytes) -> SyncMessageRef:
        del layout
        if self.fail_posts:
            self.fail_posts -= 1
            raise ConnectionError("network down")
        self.posted.append((kind, payload))
        return self.messages[self._add(kind, payload)].ref

    async def list_sync_messages(
        self, layout: VaultLayout, *, after_message_id: int, limit: int = 100
    ) -> tuple[SyncMessageRef, ...]:
        del layout
        ids = sorted(message_id for message_id in self.messages if message_id > after_message_id)[:limit]
        return tuple(self.messages[message_id].ref for message_id in ids)

    async def download_sync_document(
        self, layout: VaultLayout, message_id: int, *, max_bytes: int | None = None
    ) -> bytes:
        del layout
        stored = self.messages[message_id]
        if stored.ref.edited:
            raise IntegrityError(SYNC_MESSAGE_EDITED)
        assert stored.document is not None
        if max_bytes is not None and len(stored.document) > max_bytes:
            raise ValidationFailedError("Sync document is too large")
        self.downloads.append(message_id)
        return stored.document


class MemoryOutbox:
    """`SyncOutboxStorePort`: seqs ascend, ages come from the test clock."""

    def __init__(self, clock: MutableClock) -> None:
        self.clock = clock
        self.rows: dict[int, tuple[OutboxEntry, int]] = {}
        self.next_seq = 1
        self.recorded: list[SyncOperation] = []
        self.cleared = 0

    def add(self, operation: SyncOperation, *, size_bytes: int | None = None) -> int:
        seq = self.next_seq
        self.next_seq += 1
        size = len(canonical_json(operation.to_dict())) if size_bytes is None else size_bytes
        self.rows[seq] = (OutboxEntry(seq=seq, operation=operation, size_bytes=size), self.clock.now_ms())
        return seq

    @property
    def seqs(self) -> list[int]:
        return sorted(self.rows)

    async def record(self, operation: SyncOperation) -> None:
        self.recorded.append(operation)
        self.add(operation)

    async def pending(self, *, limit: int = 256) -> tuple[OutboxEntry, ...]:
        return await self.page(after_seq=0, limit=limit)

    async def page(self, *, after_seq: int = 0, limit: int = 500) -> tuple[OutboxEntry, ...]:
        return tuple(self.rows[seq][0] for seq in sorted(self.rows) if seq > after_seq)[:limit]

    async def backlog(self, *, after_seq: int = 0) -> OutboxBacklog:
        rows = [self.rows[seq] for seq in sorted(self.rows) if seq > after_seq]
        if not rows:
            return OutboxBacklog(count=0, oldest_age_ms=0, total_bytes=0, max_seq=0)
        oldest = min(created for _, created in rows)
        return OutboxBacklog(
            count=len(rows),
            oldest_age_ms=max(0, self.clock.now_ms() - oldest),
            total_bytes=sum(entry.size_bytes for entry, _ in rows),
            max_seq=rows[-1][0].seq,
        )

    async def remove(self, seqs: tuple[int, ...]) -> None:
        for seq in seqs:
            self.rows.pop(seq, None)

    async def stats(self) -> tuple[int, int]:
        backlog = await self.backlog()
        return backlog.count, backlog.oldest_age_ms

    async def clear(self) -> None:
        self.cleared += 1
        self.rows.clear()


class MemorySyncState:
    """`SyncStateStorePort`; `applied_batches` is shared with `RecordingApplier` like the SQLite tables."""

    def __init__(self) -> None:
        self.values: dict[str, str] = {}
        self.applied_batches: set[str] = set()

    async def get_value(self, key: str) -> str | None:
        return self.values.get(key)

    async def set_value(self, key: str, value: str) -> None:
        self.values[key] = value

    async def delete_value(self, key: str) -> None:
        self.values.pop(key, None)

    async def is_batch_applied(self, batch_id: str) -> bool:
        return batch_id in self.applied_batches


@dataclass
class AppliedBatch:
    batch_id: str
    message_id: int
    operations: tuple[SyncOperation, ...]
    sender: str | None
    sent_at: datetime | None


class RecordingApplier:
    """`SyncApplierPort` that records what the engine hands it; returns the number of fields it was given."""

    def __init__(self, state: MemorySyncState) -> None:
        self.state = state
        self.batches: list[AppliedBatch] = []
        self.snapshots: list[tuple[list[EntityState], tuple[tuple[str, str, str], ...], str | None]] = []

    async def apply_batch(
        self,
        batch_id: str,
        message_id: int,
        operations: tuple[SyncOperation, ...],
        *,
        sender: str | None = None,
        sent_at: datetime | None = None,
    ) -> int:
        self.batches.append(AppliedBatch(batch_id, message_id, operations, sender, sent_at))
        self.state.applied_batches.add(batch_id)
        return sum(len(operation.fields) for operation in operations)

    async def apply_snapshot(
        self, states: AsyncIterator[EntityState], purged: tuple[tuple[str, str, str], ...], *, source: str | None = None
    ) -> int:
        received = [state async for state in states]
        self.snapshots.append((received, purged, source))
        return sum(len(state.fields) for state in received)


class MemorySnapshotSource:
    def __init__(self) -> None:
        self.states: list[EntityState] = []
        self.purge_records: tuple[tuple[str, str, str], ...] = ()

    async def iter_states(self) -> AsyncIterator[EntityState]:
        for state in self.states:
            yield state

    async def purged(self) -> tuple[tuple[str, str, str], ...]:
        return self.purge_records


class MemoryHlc:
    def __init__(self, device_id: str) -> None:
        self.device_id = device_id
        self.counter = 0
        self.observed: list[str] = []

    async def next(self) -> str:
        self.counter += 1
        return f"{0:016d}-{self.counter:06d}-{self.device_id}"

    async def observe(self, remote_hlc: str) -> None:
        self.observed.append(remote_hlc)


class MemoryHolds:
    """`HoldStatePort`: assets not listed are `MISSING`, like rows that do not exist."""

    def __init__(self) -> None:
        self.states: dict[str, AssetHoldState] = {}
        self.calls: list[frozenset[str]] = []

    async def asset_states(self, asset_ids: frozenset[str]) -> Mapping[str, AssetHoldState]:
        self.calls.append(asset_ids)
        return {asset_id: self.states.get(asset_id, AssetHoldState.MISSING) for asset_id in asset_ids}


class CountingPublisher:
    def __init__(self, count: int = 0) -> None:
        self.count = count
        self.calls = 0

    async def publish_full_state(self) -> int:
        self.calls += 1
        return self.count


class MemoryDeviceRegistry:
    """`DeviceRepositoryPort` double."""

    def __init__(self) -> None:
        self.items: dict[str, Device] = {}

    async def list(self, *, include_removed: bool = False) -> tuple[Device, ...]:
        return tuple(item for item in self.items.values() if include_removed or item.active)

    async def get(self, device_id: str) -> Device | None:
        return self.items.get(device_id)

    async def save(self, device: Device) -> None:
        self.items[device.id] = device


class RecordingNotifier:
    def __init__(self) -> None:
        self.events: list[Any] = []

    def emit(self, event: Any) -> None:
        self.events.append(event)


def dummy_recovery() -> RecoveryWrap:
    """Header recovery wraps are opaque to the engine; a placeholder keeps the tests off the KDF."""
    return RecoveryWrap(alg="test", nonce="bm9uY2U", wrapped_keyring="d3JhcHBlZA")


class MemoryVaultSession:
    """`VaultSessionPort` (and `DeviceRemovalPort`) over `MemorySyncTransport` with real header MACs."""

    def __init__(self, transport: MemorySyncTransport, identity: DeviceIdentity, keyring: VaultKeyring) -> None:
        self.transport = transport
        self.identity = identity
        self.layout: VaultLayout | None = LAYOUT
        self.keyring: VaultKeyring | None = keyring
        self.keyring_updates: list[VaultKeyring] = []
        self.forgot_keys = 0

    async def status(self) -> VaultStatus:
        if self.keyring is None:
            return VaultStatus(state=VaultState.LOCKED, vault_id=VAULT_ID)
        return VaultStatus(state=VaultState.READY, vault_id=VAULT_ID)

    async def current(self) -> VaultContext | None:
        if self.layout is None or self.keyring is None:
            return None
        return VaultContext(layout=self.layout, keyring=self.keyring, device=self.identity, account=ACCOUNT)

    async def require(self) -> VaultContext:
        context = await self.current()
        assert context is not None
        return context

    async def device_identity(self) -> DeviceIdentity:
        return self.identity

    async def install(self, layout: VaultLayout, keyring: VaultKeyring) -> VaultStatus:
        self.layout, self.keyring = layout, keyring
        return await self.status()

    async def update_keyring(self, keyring: VaultKeyring) -> None:
        self.keyring = keyring
        self.keyring_updates.append(keyring)

    async def forget_keys_after_removal(self) -> None:
        self.forgot_keys += 1
        self.keyring = None

    async def read_header(self) -> VaultHeader | None:
        assert self.keyring is not None
        text = await self.transport.read_header_text(LAYOUT)
        if text is None:
            return None
        header = VaultHeader.from_json(text)
        if header.current_epoch not in self.keyring.keys:
            return None
        at_epoch = replace(self.keyring, current_epoch=header.current_epoch)
        if not CRYPTO.verify_header_mac(at_epoch, header.canonical_unsigned_bytes(), header.mac):
            return None
        return header

    async def update_header(self, mutate: Callable[[VaultHeader], VaultHeader]) -> VaultHeader:
        assert self.keyring is not None
        current = await self.read_header()
        assert current is not None
        signed = sign_header(mutate(current), self.keyring)
        await self.transport.publish_header_text(LAYOUT, signed.to_json())
        return signed


def sign_header(header: VaultHeader, keyring: VaultKeyring) -> VaultHeader:
    return replace(header, mac=CRYPTO.header_mac(keyring, header.canonical_unsigned_bytes()))


def make_header(
    keyring: VaultKeyring, *, snapshot: SnapshotPointer | None = None, created_at: datetime = START
) -> VaultHeader:
    header = VaultHeader(
        vault_id=keyring.vault_id,
        created_at=created_at,
        layout=LAYOUT,
        current_epoch=keyring.current_epoch,
        recovery=dummy_recovery(),
        snapshot=snapshot,
    )
    return sign_header(header, keyring)


def hlc_at(ms: int, counter: int = 0, device: str = PEER) -> str:
    return f"{ms:016d}-{counter:06d}-{device}"


def upsert(
    entity_id: str,
    at: str,
    fields: Mapping[str, Any] | None = None,
    *,
    entity: SyncEntity = SyncEntity.FOLDER,
    device: str = PEER,
) -> SyncOperation:
    return SyncOperation(
        op_id=str(uuid.uuid4()),
        hlc=at,
        device_id=device,
        entity=entity,
        entity_id=entity_id,
        kind=SyncOpKind.UPSERT,
        fields=dict(fields if fields is not None else {"name": entity_id}),
    )


def purge(entity_id: str, at: str, *, entity: SyncEntity = SyncEntity.ASSET, device: str = PEER) -> SyncOperation:
    return SyncOperation(
        op_id=str(uuid.uuid4()),
        hlc=at,
        device_id=device,
        entity=entity,
        entity_id=entity_id,
        kind=SyncOpKind.PURGE,
        fields={},
    )


def seal_batch_payload(keyring: VaultKeyring, payload: Any) -> bytes:
    return CRYPTO.seal_json(keyring, SealPurpose.SYNC, payload, aad=keyring.vault_id.encode("utf-8"))


def sealed_batch(
    keyring: VaultKeyring, *operations: SyncOperation, device: str = PEER, batch_id: str | None = None
) -> bytes:
    batch = SyncBatch(batch_id=batch_id or str(uuid.uuid4()), device_id=device, ops=tuple(operations))
    return seal_batch_payload(keyring, batch.to_dict())


@dataclass
class EngineWorld:
    """One device's `SyncEngine` wired to in-memory ports."""

    engine: SyncEngine
    clock: MutableClock
    monotonic: FakeMonotonic
    transport: MemorySyncTransport
    outbox: MemoryOutbox
    state: MemorySyncState
    applier: RecordingApplier
    snapshots: MemorySnapshotSource
    hlc: MemoryHlc
    holds: MemoryHolds
    publisher: CountingPublisher
    devices: MemoryDeviceRegistry
    vault: MemoryVaultSession
    keyring: VaultKeyring
    identity: DeviceIdentity
    notifier: RecordingNotifier | None = None
    extra: dict[str, Any] = field(default_factory=dict)

    @property
    def device_id(self) -> str:
        return self.identity.device_id

    async def context(self) -> VaultContext:
        return await self.vault.require()

    def post_peer_batch(
        self, *operations: SyncOperation, device: str = PEER, keyring: VaultKeyring | None = None, **kwargs: Any
    ) -> int:
        return self.transport.add_document(
            SyncMessageKind.BATCH, sealed_batch(keyring or self.keyring, *operations, device=device), **kwargs
        )

    def publish_header(self, header: VaultHeader) -> int:
        self.transport.header_id = self.transport.add_text(SyncMessageKind.HEADER, header.to_json())
        return self.transport.header_id

    def value(self, key: str) -> str | None:
        return self.state.values.get(key)


def make_engine_world(
    *,
    policy: SyncPolicy | None = None,
    keyring: VaultKeyring | None = None,
    with_header: bool = True,
    notifier: RecordingNotifier | None = None,
    crypto: Any = None,
    applier_factory: Callable[[MemorySyncState, MemoryDeviceRegistry], RecordingApplier] | None = None,
) -> EngineWorld:
    clock = MutableClock()
    monotonic = FakeMonotonic()
    transport = MemorySyncTransport(clock)
    identity = CRYPTO.generate_device_identity()
    keyring = keyring or CRYPTO.generate_keyring(VAULT_ID)
    vault = MemoryVaultSession(transport, identity, keyring)
    state = MemorySyncState()
    outbox = MemoryOutbox(clock)
    devices = MemoryDeviceRegistry()
    applier = applier_factory(state, devices) if applier_factory is not None else RecordingApplier(state)
    snapshots = MemorySnapshotSource()
    hlc = MemoryHlc(identity.device_id)
    holds = MemoryHolds()
    publisher = CountingPublisher()
    engine = SyncEngine(
        vault=vault,
        transport=transport,  # type: ignore[arg-type]
        crypto=crypto or CRYPTO,
        outbox=outbox,
        state=state,
        applier=applier,
        snapshots=snapshots,
        hlc=hlc,
        holds=holds,
        publisher=publisher,
        devices=devices,
        clock=clock,
        policy=policy or SyncPolicy(),
        sleep=monotonic.sleep,
        monotonic=monotonic,
        notifier=notifier,
    )
    world = EngineWorld(
        engine=engine,
        clock=clock,
        monotonic=monotonic,
        transport=transport,
        outbox=outbox,
        state=state,
        applier=applier,
        snapshots=snapshots,
        hlc=hlc,
        holds=holds,
        publisher=publisher,
        devices=devices,
        vault=vault,
        keyring=keyring,
        identity=identity,
        notifier=notifier,
    )
    if with_header:
        world.publish_header(make_header(keyring))
    return world


def entity_state(entity_id: str, fields: Mapping[str, Any], clocks: Mapping[str, str]) -> EntityState:
    return EntityState(entity=SyncEntity.FOLDER, entity_id=entity_id, fields=dict(fields), clocks=dict(clocks))


def ops_of(batches: Sequence[AppliedBatch]) -> list[str]:
    return [operation.entity_id for batch in batches for operation in batch.operations]
