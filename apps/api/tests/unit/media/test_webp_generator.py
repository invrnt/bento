from __future__ import annotations

import asyncio
from datetime import UTC, datetime
from pathlib import Path

from PIL import Image

from bento.adapters.media.generator import LocalMediaGenerator, _webp_supported
from bento.domain.assets import Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState
from bento.domain.storage import BlobKind


def test_local_media_generator_produces_compact_webp_micro_and_preview(tmp_path: Path) -> None:
    source = tmp_path / "photo.jpg"
    img = Image.new("RGB", (2000, 1500), (40, 120, 200))
    img.save(source, format="JPEG", quality=92)
    now = datetime(2026, 1, 1, tzinfo=UTC)
    asset = Asset(
        id="asset_webp_1",
        kind=AssetKind.IMAGE,
        mode=AssetMode.PHOTOS,
        folder_id=None,
        filename="photo.jpg",
        favorite=False,
        metadata=AssetMetadata(
            original_filename="photo.jpg", mime_type="image/jpeg", size_bytes=source.stat().st_size, sha256="a" * 64
        ),
        processing_state=ProcessingState.THUMBNAIL_PENDING,
        created_at=now,
        updated_at=now,
    )
    generator = LocalMediaGenerator(tmp_path / "cache")
    outputs = asyncio.run(generator.generate(asset, source))

    assert [(item.kind, item.width, item.height) for item in outputs] == [
        (BlobKind.THUMBNAIL, 256, 192),
        (BlobKind.PREVIEW, 1600, 1200),
    ]
    assert outputs[0].thumbhash is not None
    assert outputs[1].thumbhash is None
    if _webp_supported():
        assert outputs[0].mime_type == "image/webp" and outputs[0].path.read_bytes()[:4] == b"RIFF"
        assert outputs[1].mime_type == "image/webp" and outputs[1].path.read_bytes()[:4] == b"RIFF"
    asyncio.run(generator.cleanup(outputs))
    assert not any(item.path.exists() for item in outputs)
