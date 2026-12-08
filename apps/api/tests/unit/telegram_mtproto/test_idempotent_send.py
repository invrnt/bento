"""Idempotent part sends: a retry adopts the message an earlier attempt posted instead of sending it again."""

from __future__ import annotations

import asyncio
import hashlib
import os
from dataclasses import replace
from datetime import UTC, datetime
from pathlib import Path

import pytest
from tests.unit.telegram_mtproto.fake_telethon import FakeTelethonClient, fail_on, make_session
from tests.unit.telegram_mtproto.test_transport_parts_chats import _layout

from bento.adapters.security import StreamingBlobCipher, VaultCrypto
from bento.adapters.storage.telegram_vault_blob_store import (
    TelegramVaultBlobStore,
    UploadSession,
    UploadState,
    _part_filename,
)
from bento.adapters.telegram_mtproto.parts import MtprotoRemotePartStore
from bento.application.spaces import SpaceSessions
from bento.domain.account import TelegramAccount
from bento.domain.assets import AssetMetadata
from bento.domain.errors import DomainError
from bento.domain.storage import BlobKind, BlobRef
from bento.domain.telegram import RemotePart
from bento.ports.blob_store import RemoteBlobUpload
from bento.ports.vault import VaultContext

CRYPTO = VaultCrypto()
NOW = datetime(2026, 12, 1, 12, tzinfo=UTC)


class Clock:
    def now(self) -> datetime:
        return NOW


class Vault:
    def __init__(self, context: VaultContext) -> None:
        self.context = context

    async def current(self) -> VaultContext:
        return self.context

    async def require(self) -> VaultContext:
        return self.context


class MemorySessions:
    """`UploadSessionStorePort` in memory; `get` hands back what `save` stored, like the SQLite store."""

    def __init__(self) -> None:
        self.rows: dict[str, UploadSession] = {}

    async def get(self, session_id: str) -> UploadSession | None:
        return self.rows.get(session_id)

    async def save(self, session: UploadSession) -> None:
        self.rows[session.id] = replace(session, resumed=False)

    async def delete(self, session_id: str) -> None:
        self.rows.pop(session_id, None)

    async def delete_for_blob(self, blob_ref_id: str) -> None:
        self.rows = {key: row for key, row in self.rows.items() if row.blob_ref_id != blob_ref_id}

    async def purge_completed(self, *, before: datetime) -> int:
        return 0


class NoCatalog:
    async def get(self, blob_id: str) -> BlobRef | None:
        return None

    async def pin_cipher_header(self, blob_id: str, cipher_header_sha256: str) -> bool:
        return False


class World:
    def __init__(self, tmp_path: Path) -> None:
        self.tmp_path = tmp_path
        self.client = FakeTelethonClient("1signed-in")
        session, _ = make_session(self.client)
        self.layout = _layout(self.client)
        self.parts = MtprotoRemotePartStore(session)
        self.sessions = MemorySessions()
        keyring = CRYPTO.generate_keyring(self.layout.vault_id)
        context = VaultContext(
            layout=self.layout,
            keyring=keyring,
            device=CRYPTO.generate_device_identity(),
            account=TelegramAccount(user_id=1, display_name="Ana"),
        )
        self.store = TelegramVaultBlobStore(
            spaces=SpaceSessions(Vault(context)),  # type: ignore[arg-type]
            parts=self.parts,  # type: ignore[arg-type]
            cipher=StreamingBlobCipher(),
            sessions=self.sessions,
            catalog=NoCatalog(),
            clock=Clock(),
            temp_dir=tmp_path / "tmp",
            part_size_bytes=64 * 1024,
        )

    def source(self, size: int, name: str = "video.mp4") -> tuple[Path, AssetMetadata]:
        path = self.tmp_path / name
        data = os.urandom(size)
        path.write_bytes(data)
        return path, AssetMetadata(
            original_filename=name, mime_type="video/mp4", size_bytes=size, sha256=hashlib.sha256(data).hexdigest()
        )

    def documents(self) -> list[object]:
        return [
            message
            for message in self.client.channel(self.layout.files_channel_id).messages
            if message.data is not None
        ]

    def store_once(self, path: Path, metadata: AssetMetadata) -> BlobRef:
        return asyncio.run(self.store.store(str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata))

    def restored(self, ref: BlobRef) -> bytes:
        destination = self.tmp_path / "restored.bin"
        asyncio.run(self.store.download(ref, destination))
        return destination.read_bytes()


def test_a_retry_after_a_lost_send_answer_adopts_the_posted_part(tmp_path: Path) -> None:
    w = World(tmp_path)
    path, metadata = w.source(150_000)  # three parts of 64 KiB
    # The second part reaches the channel, but its answer never comes back.
    sent = 0
    original = w.client.send_file

    async def send_file(entity: object, file: object, **kwargs: object) -> object:
        nonlocal sent
        sent += 1
        if sent == 2:
            w.client.failures.append(fail_on("send_file_answer", ConnectionError("answer lost")))
        return await original(entity, file, **kwargs)

    w.client.send_file = send_file  # type: ignore[method-assign]
    with pytest.raises(DomainError):
        w.store_once(path, metadata)
    [interrupted] = w.sessions.rows.values()
    assert len(interrupted.completed_parts) == 1 and len(w.documents()) == 2

    ref = w.store_once(path, metadata)

    assert sent == 3  # the second part was not sent again
    assert len(w.documents()) == len(ref.parts) == 3
    assert ref.parts[1].remote().message_id == w.documents()[1].id  # type: ignore[attr-defined]
    assert w.documents()[1].filename == _part_filename(interrupted, 1)  # type: ignore[attr-defined]
    assert w.restored(ref) == path.read_bytes()
    assert w.sessions.rows[interrupted.id].state == UploadState.COMPLETED


def test_the_first_attempt_never_searches_and_names_parts_after_the_session(tmp_path: Path) -> None:
    w = World(tmp_path)
    path, metadata = w.source(150_000)

    ref = w.store_once(path, metadata)

    assert w.client.calls_of("iter_messages") == []
    [session] = w.sessions.rows.values()
    names = [message.filename for message in w.documents()]  # type: ignore[attr-defined]
    assert names == [_part_filename(session, index) for index in range(3)]
    assert len(set(names)) == 3 and all(name.endswith(".bpart") and len(name) == 30 for name in names)
    assert w.restored(ref) == path.read_bytes()


def test_a_resumed_upload_whose_part_never_arrived_sends_it(tmp_path: Path) -> None:
    w = World(tmp_path)
    path, metadata = w.source(150_000)
    w.client.failures.append(fail_on("send_file", ConnectionError("not sent")))

    with pytest.raises(DomainError):
        w.store_once(path, metadata)
    assert w.documents() == []
    ref = w.store_once(path, metadata)

    assert len(w.client.calls_of("iter_messages")) == 1  # one read of the recent history: nothing
    assert len(w.documents()) == len(ref.parts) == 3
    assert w.restored(ref) == path.read_bytes()


def test_a_name_match_of_another_size_or_an_edited_message_is_not_adopted(tmp_path: Path) -> None:
    w = World(tmp_path)
    path, metadata = w.source(150_000)
    w.client.failures.append(fail_on("send_file", ConnectionError("not sent")))
    with pytest.raises(DomainError):
        w.store_once(path, metadata)
    [interrupted] = w.sessions.rows.values()
    name = _part_filename(interrupted, 0)
    w.client.post(w.layout.files_channel_id, data=b"x" * 100, filename=name)
    w.client.post(w.layout.files_channel_id, data=b"y" * (64 * 1024), filename=name, edit_date=NOW)

    ref = w.store_once(path, metadata)

    assert len(w.documents()) == 5 and ref.parts[0].remote().message_id == w.documents()[2].id  # type: ignore[attr-defined]
    assert w.restored(ref) == path.read_bytes()


def test_find_part_reads_recent_history_once_and_never_searches(tmp_path: Path) -> None:
    w = World(tmp_path)
    w.client.post(w.layout.files_channel_id, data=b"a" * 10, filename="abc.bpart")
    w.client.post(w.layout.files_channel_id, data=b"b" * 10, filename="other.bpart")
    w.client.post(w.layout.files_channel_id, message="abc.bpart")  # text only: never a part

    assert asyncio.run(w.parts.find_part(w.layout, "abc.bpart", 10)) == RemotePart(w.layout.files_channel_id, 1, 10)
    assert asyncio.run(w.parts.find_part(w.layout, "abc.bpart", 11)) is None
    assert asyncio.run(w.parts.find_part(w.layout, "missing.bpart", 10)) is None
    [read] = w.client.calls_of("iter_messages")  # cached: `messages.search` is throttled hard
    assert read["search"] is None and read["filter"] is None and read["limit"] == 100


def test_an_album_answer_lost_is_adopted_item_by_item(tmp_path: Path) -> None:
    w = World(tmp_path)
    sources = [w.source(2_000 + index, f"thumb{index}.webp") for index in range(3)]
    uploads = [
        RemoteBlobUpload(source_ref=str(path), asset_id=f"asset_{index}", kind=BlobKind.THUMBNAIL, metadata=metadata)
        for index, (path, metadata) in enumerate(sources)
    ]
    w.client.failures.append(fail_on("send_file_answer", ConnectionError("answer lost")))

    with pytest.raises(DomainError):
        asyncio.run(w.store.store_many(uploads))
    assert len(w.documents()) == 3 and all(row.state == UploadState.UPLOADING for row in w.sessions.rows.values())

    refs = asyncio.run(w.store.store_many(uploads))

    assert len(w.client.calls_of("send_file")) == 1 and len(w.documents()) == 3
    assert sorted(ref.parts[0].remote().message_id for ref in refs) == [message.id for message in w.documents()]  # type: ignore[attr-defined]
    for ref, (path, _) in zip(refs, sources, strict=True):
        assert w.restored(ref) == path.read_bytes()
