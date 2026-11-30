from __future__ import annotations

import asyncio
import base64
from contextlib import asynccontextmanager
from datetime import UTC, datetime
from pathlib import Path

from PIL import Image

from bento.adapters.media.generator import LocalMediaGenerator, thumbhash_of_file
from bento.application.media.service import GeneratedMediaFile, MediaProcessingService
from bento.domain.assets import Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState
from bento.domain.manifest import ManifestEventType
from bento.domain.storage import BlobKind, BlobRef, StorageBackend

NOW = datetime(2026, 1, 1, tzinfo=UTC)


def _asset() -> Asset:
    return Asset(
        id="asset_1",
        kind=AssetKind.IMAGE,
        mode=AssetMode.PHOTOS,
        folder_id=None,
        filename="a.jpg",
        favorite=False,
        metadata=AssetMetadata(original_filename="a.jpg", mime_type="image/jpeg", size_bytes=10, sha256="c" * 64),
        processing_state=ProcessingState.THUMBNAIL_PENDING,
        created_at=NOW,
        updated_at=NOW,
    )


class _Assets:
    def __init__(self, asset: Asset) -> None:
        self.asset = asset
        self.saved: list[Asset] = []

    async def get(self, asset_id: str) -> Asset | None:
        return self.asset

    async def save(self, asset: Asset) -> None:
        self.asset = asset
        self.saved.append(asset)


class _BlobRefs:
    async def add(self, blob_ref: BlobRef) -> None: ...

    async def latest_for_asset(self, asset_id: str, kind: BlobKind) -> BlobRef | None:
        return _ref("orig", kind)


class _Thumbnails:
    async def add(self, *, asset_id: str, blob_ref: BlobRef, width: int | None, height: int | None) -> None: ...


class _Store:
    def __init__(self) -> None:
        self.count = 0

    async def store(self, source_ref: str, *, asset_id: str | None, kind: BlobKind, metadata: AssetMetadata) -> BlobRef:
        self.count += 1
        return _ref(f"blob_{self.count}", kind)


class _Materializer:
    @asynccontextmanager
    async def materialize(self, blob_ref: BlobRef):  # noqa: ANN201
        yield Path("source.jpg")


class _Generator:
    def __init__(self, files: tuple[GeneratedMediaFile, ...]) -> None:
        self.files = files

    async def generate(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        return self.files

    async def cleanup(self, generated_files: tuple[GeneratedMediaFile, ...]) -> None: ...


class _Manifest:
    def __init__(self) -> None:
        self.events: list[tuple[ManifestEventType, str, dict[str, object]]] = []

    async def append(self, *, type, entity_type, entity_id, payload):  # noqa: A002, ANN001, ANN201
        self.events.append((type, entity_id, payload))


class _Clock:
    def now(self) -> datetime:
        return NOW


def _ref(blob_id: str, kind: BlobKind) -> BlobRef:
    return BlobRef(id=blob_id, asset_id="asset_1", backend=StorageBackend.LOCAL, kind=kind, object_key=f"k/{blob_id}", size_bytes=1)


def _generated(kind: BlobKind, thumbhash: str | None, width: int) -> GeneratedMediaFile:
    return GeneratedMediaFile(
        path=Path(f"{width}.jpg"),
        kind=kind,
        filename=f"{width}.jpg",
        mime_type="image/jpeg",
        size_bytes=1,
        sha256="d" * 64,
        width=width,
        height=width,
        thumbhash=thumbhash,
    )


def test_thumbhash_of_the_small_thumbnail_is_saved_with_a_manifest_event() -> None:
    assets = _Assets(_asset())
    manifest = _Manifest()
    service = MediaProcessingService(
        assets=assets,  # type: ignore[arg-type]
        blob_refs=_BlobRefs(),
        thumbnails=_Thumbnails(),
        blob_store=_Store(),  # type: ignore[arg-type]
        materializer=_Materializer(),
        generator=_Generator(
            (
                _generated(BlobKind.THUMBNAIL, "3OcRJYB4d3h/iIeHeEh3eIhw+j3A", 256),
                _generated(BlobKind.THUMBNAIL, None, 512),
                _generated(BlobKind.PREVIEW, None, 1600),
            )
        ),
        manifest=manifest,  # type: ignore[arg-type]
        clock=_Clock(),
    )
    asyncio.run(service.process_asset_media("asset_1"))
    assert assets.asset.metadata.thumbhash == "3OcRJYB4d3h/iIeHeEh3eIhw+j3A"
    assert assets.asset.processing_state == ProcessingState.THUMBNAIL_READY
    updates = [event for event in manifest.events if event[0] == ManifestEventType.ASSET_UPDATED]
    assert updates == [(ManifestEventType.ASSET_UPDATED, "asset_1", {"thumbhash": "3OcRJYB4d3h/iIeHeEh3eIhw+j3A"})]


def test_local_generator_sets_thumbhash_on_the_256_thumbnail_only(tmp_path: Path) -> None:
    source = tmp_path / "a.jpg"
    Image.new("RGB", (300, 200), (30, 140, 220)).save(source)
    generator = LocalMediaGenerator(tmp_path / "cache")
    files = asyncio.run(generator.generate(_asset(), source))
    small = next(file for file in files if file.width == 256)
    raw = base64.b64decode(small.thumbhash or "")
    assert 5 <= len(raw) <= 32 and raw[4] & 0x80  # landscape
    assert [file.thumbhash is not None for file in files].count(True) == 1
    assert thumbhash_of_file(small.path) is not None
    assert thumbhash_of_file(tmp_path / "missing.jpg") is None
    asyncio.run(generator.cleanup(files))
