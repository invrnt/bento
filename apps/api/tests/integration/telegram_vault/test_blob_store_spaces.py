"""The vault blob store resolves the keyring and channel of each blob's space (shared-spaces contract § 10)."""

from __future__ import annotations

import asyncio
import hashlib
import os
from dataclasses import replace
from datetime import UTC, datetime
from pathlib import Path

import pytest
from sqlalchemy import select
from tests.integration.telegram_vault.support import VaultDevice, make_vault_device

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import UploadSessionModel
from bento.adapters.storage.telegram_vault_blob_store import (
    RemoteBlobUpload,
    SQLiteUploadSessionStore,
    UploadSession,
    UploadState,
)
from bento.domain.assets import AssetMetadata
from bento.domain.errors import IntegrityError
from bento.domain.security import BlobCipherParams, VaultKeyring
from bento.domain.spaces import (
    PERSONAL_SPACE,
    PERSONAL_SPACE_ID,
    SpaceInfo,
    SpaceKind,
    SpaceNotFoundError,
    SpaceRole,
)
from bento.domain.storage import BlobKind
from bento.domain.telegram import RemotePart
from bento.domain.vault import VaultLayout
from bento.ports.spaces import SpaceContext

SHARED = "spc_family"


def run(coroutine):  # type: ignore[no-untyped-def]
    return asyncio.run(coroutine)


class TwoSpaces:
    """`SpaceSessionPort` with the personal vault plus one shared space that has its own keyring."""

    def __init__(self, device: VaultDevice, shared_keyring: VaultKeyring) -> None:
        self.device = device
        self.shared_keyring = shared_keyring
        self.required: list[str] = []

    async def spaces(self) -> list[SpaceInfo]:
        return [PERSONAL_SPACE, SpaceInfo(space_id=SHARED, kind=SpaceKind.SHARED, role=SpaceRole.MEMBER)]

    async def current(self, space_id: str) -> SpaceContext | None:
        context = await self.device.vault.current()
        if context is None or space_id not in {PERSONAL_SPACE_ID, SHARED}:
            return None
        return self._context(context, space_id)

    async def require(self, space_id: str) -> SpaceContext:
        self.required.append(space_id)
        if space_id not in {PERSONAL_SPACE_ID, SHARED}:
            raise SpaceNotFoundError(space_id)
        return self._context(await self.device.vault.require(), space_id)

    async def update_keyring(self, space_id: str, keyring: VaultKeyring) -> None:
        raise NotImplementedError

    def _context(self, context: SpaceContext, space_id: str) -> SpaceContext:
        if space_id == PERSONAL_SPACE_ID:
            return context
        return replace(context, keyring=self.shared_keyring, space_id=SHARED, kind=SpaceKind.SHARED)


class AlbumParts:
    """Delegates to the fake part store and records each album request."""

    def __init__(self, inner: object) -> None:
        self.inner = inner
        self.albums: list[int] = []

    async def upload_parts(self, layout: VaultLayout, items: list[tuple[Path, str]]) -> tuple[RemotePart, ...]:
        self.albums.append(len(items))
        return tuple([await self.inner.upload_part(layout, path, filename=name) for path, name in items])  # type: ignore[attr-defined]

    def __getattr__(self, name: str) -> object:
        return getattr(self.inner, name)


async def _ready_device(tmp_path: Path) -> VaultDevice:
    device = make_vault_device(tmp_path, tmp_path / "cloud", "desk")
    await device.sign_in()
    await device.vault.create()
    return device


async def _two_spaces(device: VaultDevice) -> TwoSpaces:
    layout = (await device.vault.require()).layout
    return TwoSpaces(device, device.crypto.generate_keyring(layout.vault_id))


def _source(tmp_path: Path, size: int, name: str) -> tuple[Path, AssetMetadata]:
    path = tmp_path / name
    data = os.urandom(size)
    path.write_bytes(data)
    metadata = AssetMetadata(
        original_filename=name, mime_type="image/webp", size_bytes=size, sha256=hashlib.sha256(data).hexdigest()
    )
    return path, metadata


def _session_spaces(device: VaultDevice) -> dict[str, str]:
    with session_scope(device.sessions) as session:
        rows = session.execute(select(UploadSessionModel.blob_ref_id, UploadSessionModel.space_id)).all()
        return dict(rows)


def test_personal_uploads_keep_the_personal_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        device = await _ready_device(tmp_path)
        store = device.blob_store()
        path, metadata = _source(tmp_path, 150_000, "video.mp4")

        ref = await store.store(str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata)

        assert ref.space_id == PERSONAL_SPACE_ID
        assert _session_spaces(device) == {ref.id: PERSONAL_SPACE_ID}
        assert await store.probe() is True
        restored = tmp_path / "restored.bin"
        await store.download(ref, restored)
        assert restored.read_bytes() == path.read_bytes()

    run(scenario())


def test_a_space_upload_uses_that_space_keyring_and_carries_its_id(tmp_path: Path) -> None:
    async def scenario() -> None:
        device = await _ready_device(tmp_path)
        spaces = await _two_spaces(device)
        store = device.blob_store(spaces=spaces)
        path, metadata = _source(tmp_path, 150_000, "video.mp4")

        ref = await store.store(
            str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata, space_id=SHARED
        )

        assert ref.space_id == SHARED
        assert spaces.required == [SHARED]
        assert _session_spaces(device) == {ref.id: SHARED}
        restored = tmp_path / "restored.bin"
        await store.download(ref, restored)
        assert restored.read_bytes() == path.read_bytes()
        assert await store.read_range(ref, 10, 20) == path.read_bytes()[10:30]
        # The personal keyring cannot open it: the ref's space picks the key.
        with pytest.raises(IntegrityError):
            await store.download(replace(ref, space_id=PERSONAL_SPACE_ID), tmp_path / "wrong.bin")

    run(scenario())


def test_the_same_content_in_two_spaces_gets_two_sessions(tmp_path: Path) -> None:
    async def scenario() -> None:
        device = await _ready_device(tmp_path)
        store = device.blob_store(spaces=await _two_spaces(device))
        path, metadata = _source(tmp_path, 50_000, "photo.jpg")

        personal = await store.store(str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata)
        shared = await store.store(
            str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata, space_id=SHARED
        )
        again = await store.store(str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata)

        assert personal.id != shared.id
        assert again.id == personal.id  # the completed personal session is reused, not the shared one
        assert _session_spaces(device) == {personal.id: PERSONAL_SPACE_ID, shared.id: SHARED}

    run(scenario())


def test_store_many_groups_uploads_by_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        device = await _ready_device(tmp_path)
        spaces = await _two_spaces(device)
        parts = AlbumParts(device.runtime.parts)
        store = device.blob_store(spaces=spaces, parts=parts, part_size_bytes=1024 * 1024)
        uploads = []
        for index in range(5):
            path, metadata = _source(tmp_path, 2_000 + index, f"thumb_{index}.webp")
            space_id = SHARED if index % 2 else PERSONAL_SPACE_ID
            uploads.append(RemoteBlobUpload(str(path), f"asset_{index}", BlobKind.THUMBNAIL, metadata, space_id))

        refs = await store.store_many(uploads)

        assert [ref.space_id for ref in refs] == [upload.space_id for upload in uploads]
        assert sorted(parts.albums) == [2, 3]  # one album per space, never mixed
        assert sorted(set(spaces.required)) == [PERSONAL_SPACE_ID, SHARED]
        for upload, ref in zip(uploads, refs, strict=True):
            restored = tmp_path / f"{ref.id}.out"
            await store.download(ref, restored)
            assert restored.read_bytes() == Path(upload.source_ref).read_bytes()

    run(scenario())


def test_unknown_spaces_are_rejected(tmp_path: Path) -> None:
    async def scenario() -> None:
        device = await _ready_device(tmp_path)
        store = device.blob_store()
        path, metadata = _source(tmp_path, 4_000, "photo.jpg")
        ref = await store.store(str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata)
        stranger = replace(ref, space_id="spc_unknown")

        with pytest.raises(SpaceNotFoundError):
            await store.store(
                str(path), asset_id="asset_1", kind=BlobKind.ORIGINAL, metadata=metadata, space_id="spc_unknown"
            )
        with pytest.raises(SpaceNotFoundError):
            await store.store_many(
                [RemoteBlobUpload(str(path), "asset_1", BlobKind.ORIGINAL, metadata, space_id="spc_unknown")]
            )
        with pytest.raises(SpaceNotFoundError):
            await store.download(stranger, tmp_path / "x")
        with pytest.raises(SpaceNotFoundError):
            await store.read_range(stranger, 0, 10)
        with pytest.raises(SpaceNotFoundError):
            await store.delete_ref(stranger)
        await store.delete_ref(ref)
        assert _session_spaces(device) == {}

    run(scenario())


def test_upload_sessions_persist_their_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        device = await _ready_device(tmp_path)
        sessions = SQLiteUploadSessionStore(device.sessions)
        now = datetime(2026, 12, 1, 12, tzinfo=UTC)
        upload = UploadSession(
            id="up_space",
            blob_ref_id="tgb_space",
            asset_id="asset_1",
            source_path=str(tmp_path / "a.bin"),
            blob_kind=BlobKind.ORIGINAL,
            params=BlobCipherParams(epoch=1, file_salt=b"s" * 16, nonce_prefix=b"n" * 7, segment_size=65536),
            plaintext_size=10,
            ciphertext_size=100,
            completed_parts=(),
            state=UploadState.UPLOADING,
            created_at=now,
            updated_at=now,
            space_id=SHARED,
        )

        await sessions.save(upload)
        loaded = await sessions.get("up_space")

        assert loaded is not None and loaded.space_id == SHARED
        await sessions.save(replace(upload, id="up_personal", blob_ref_id="tgb_personal", space_id=PERSONAL_SPACE_ID))
        personal = await sessions.get("up_personal")
        assert personal is not None and personal.space_id == PERSONAL_SPACE_ID

    run(scenario())
