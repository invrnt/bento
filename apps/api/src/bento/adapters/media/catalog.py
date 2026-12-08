from __future__ import annotations

import shutil
import tempfile
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from pathlib import Path

from sqlalchemy import Select, desc, select, update
from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import BlobRefModel, ThumbnailModel
from bento.adapters.repositories.ids import new_id
from bento.adapters.repositories.mappers import blob_ref_from_model, blob_ref_to_model
from bento.domain.errors import StorageUnavailableError, ValidationFailedError
from bento.domain.security import EncryptionMode
from bento.domain.storage import BlobKind, BlobRef, StorageBackend
from bento.ports.blob_store import BlobStorePort
from bento.ports.repositories import ClockPort


class SQLiteBlobRefCatalog:
    def __init__(self, session_factory: sessionmaker[Session], clock: ClockPort) -> None:
        self._session_factory = session_factory
        self._clock = clock

    async def add(self, blob_ref: BlobRef) -> None:
        with session_scope(self._session_factory) as session:
            session.merge(blob_ref_to_model(blob_ref, created_at=self._clock.now()))

    async def get(self, blob_id: str) -> BlobRef | None:
        with session_scope(self._session_factory) as session:
            model = session.get(BlobRefModel, blob_id)
            return blob_ref_from_model(model) if model is not None else None

    async def pin_cipher_header(self, blob_id: str, cipher_header_sha256: str) -> bool:
        """Backfill the header digest of a ref synced before the field existed; a set digest is never replaced.

        Runs on the connection, below the ORM, so sync capture does not turn this local check into a `blob` op.
        """
        statement = (
            update(BlobRefModel)
            .where(BlobRefModel.id == blob_id, BlobRefModel.cipher_header_sha256.is_(None))
            .values(cipher_header_sha256=cipher_header_sha256)
        )
        with session_scope(self._session_factory) as session:
            return session.connection().execute(statement).rowcount > 0

    async def latest_for_asset(self, asset_id: str, kind: BlobKind) -> BlobRef | None:
        statement: Select[tuple[BlobRefModel]] = (
            select(BlobRefModel)
            .where(BlobRefModel.asset_id == asset_id, BlobRefModel.kind == kind.value)
            .order_by(BlobRefModel.created_at.desc(), BlobRefModel.id.desc())
            .limit(1)
        )
        with session_scope(self._session_factory) as session:
            model = session.scalar(statement)
            return blob_ref_from_model(model) if model is not None else None


class SQLiteThumbnailCatalog:
    def __init__(
        self,
        session_factory: sessionmaker[Session],
        clock: ClockPort,
        blob_refs: SQLiteBlobRefCatalog,
    ) -> None:
        self._session_factory = session_factory
        self._clock = clock
        self._blob_refs = blob_refs

    async def add(self, *, asset_id: str, blob_ref: BlobRef, width: int | None, height: int | None) -> None:
        await self._blob_refs.add(blob_ref)
        with session_scope(self._session_factory) as session:
            session.add(
                ThumbnailModel(
                    id=new_id("thumb"),
                    asset_id=asset_id,
                    blob_ref_id=blob_ref.id,
                    width=width,
                    height=height,
                    created_at=self._clock.now(),
                )
            )

    async def latest_thumbnail_blob(self, asset_id: str) -> BlobRef | None:
        statement = (
            select(BlobRefModel)
            .join(ThumbnailModel, ThumbnailModel.blob_ref_id == BlobRefModel.id)
            .where(ThumbnailModel.asset_id == asset_id)
            .order_by(desc(ThumbnailModel.width), ThumbnailModel.created_at.desc(), ThumbnailModel.id.desc())
            .limit(1)
        )
        with session_scope(self._session_factory) as session:
            model = session.scalar(statement)
            return blob_ref_from_model(model) if model is not None else None


class LocalBlobPathResolver:
    def __init__(self, root_dir: Path | str) -> None:
        self._root_dir = Path(root_dir)

    def resolve(self, blob_ref: BlobRef) -> Path:
        if blob_ref.backend != StorageBackend.LOCAL:
            raise StorageUnavailableError(blob_ref.backend.value)
        object_path = Path(blob_ref.object_key)
        if object_path.is_absolute() or ".." in object_path.parts:
            raise ValidationFailedError("Invalid blob object key")
        root = self._root_dir.resolve()
        path = (root / object_path).resolve()
        if not path.is_relative_to(root):
            raise ValidationFailedError("Invalid blob object key")
        if not path.is_file():
            raise StorageUnavailableError(blob_ref.backend.value)
        return path


class BlobSourceMaterializer:
    def __init__(
        self,
        *,
        blob_store: BlobStorePort,
        local_resolver: LocalBlobPathResolver,
        temp_dir: Path | str,
    ) -> None:
        self._blob_store = blob_store
        self._local_resolver = local_resolver
        self._temp_dir = Path(temp_dir)

    @asynccontextmanager
    async def materialize(self, blob_ref: BlobRef) -> AsyncIterator[Path]:
        if blob_ref.backend == StorageBackend.LOCAL and blob_ref.encryption.mode == EncryptionMode.NONE:
            yield self._local_resolver.resolve(blob_ref)
            return

        self._temp_dir.mkdir(parents=True, exist_ok=True)
        # A private (0700) directory per download: nobody else can plant a file or symlink at the plaintext path
        # between choosing the name and writing it, as they could with a deleted-then-reused temp file name.
        private_dir = Path(tempfile.mkdtemp(prefix="source-", dir=self._temp_dir))
        try:
            yield await self._blob_store.download(blob_ref, private_dir / "source.tmp")
        finally:
            shutil.rmtree(private_dir, ignore_errors=True)
