"""Thumbnails, previews, PDF pages, and metadata through the `MediaTools` bridge (ImageDecoder,
MediaMetadataRetriever, PdfRenderer, ExifInterface). Pillow (`LocalMediaGenerator`) is the fallback for images
the system cannot decode; there is no ffmpeg or pypdfium2 on Android, so `BridgeMediaMetadataReader` is the
`VideoTagReaderPort` of the upload metadata extractor there."""

from __future__ import annotations

import asyncio
import shutil
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from bento.adapters.android.bridge import BridgeUnsupportedError, call_json
from bento.adapters.media.generator import LocalMediaGenerator, thumbhash_of_file
from bento.adapters.media.generator import _generated_file as generated_file
from bento.adapters.media.video_tags import VideoTags, parse_tag_datetime
from bento.adapters.ocr.pdf import PDFPageRender
from bento.domain.assets import Asset, AssetKind
from bento.domain.errors import UnsupportedMediaTypeError
from bento.domain.storage import BlobKind
from bento.ports.media import GeneratedMediaFile

MICRO_QUALITY = 65
PREVIEW_QUALITY = 78
VIDEO_PREVIEW_QUALITY = 75
# (label, max side, kind, quality, format). Grids use 256 WebP micro-thumbnails; viewers use 1600/1024 WebP previews.
IMAGE_OUTPUTS = (
    ("thumb-sm", 256, BlobKind.THUMBNAIL, MICRO_QUALITY, "webp"),
    ("preview", 1600, BlobKind.PREVIEW, PREVIEW_QUALITY, "webp"),
)
VIDEO_OUTPUTS = (
    ("video-thumb-sm", 256, BlobKind.THUMBNAIL, MICRO_QUALITY, "webp"),
    ("video-preview", 1024, BlobKind.PREVIEW, VIDEO_PREVIEW_QUALITY, "webp"),
)
PDF_OUTPUTS = (
    ("pdf-thumb", 256, BlobKind.THUMBNAIL, "webp"),
    ("pdf-preview", 1600, BlobKind.PREVIEW, "webp"),
)
VIDEO_FRAME_AT_MS = 1000
OCR_PAGE_MAX_SIDE = 2000
OCR_MAX_PAGES = 50


class BridgeMediaGenerator:
    """`MediaGeneratorPort` (`application/media/service.py`) on the `MediaTools` bridge."""

    def __init__(self, bridge: Any, cache_dir: Path | str, *, fallback: LocalMediaGenerator | None = None) -> None:
        self._bridge = bridge
        self._cache_dir = Path(cache_dir)
        self._fallback = fallback or LocalMediaGenerator(self._cache_dir)

    async def generate(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        if asset.kind == AssetKind.IMAGE:
            try:
                return await asyncio.to_thread(self._images, asset, source_path)
            except BridgeUnsupportedError:
                return await self._pillow(asset, source_path)
        if asset.kind == AssetKind.VIDEO:
            return await asyncio.to_thread(self._video, asset, source_path)
        if asset.kind == AssetKind.PDF:
            return await asyncio.to_thread(self._pdf, asset, source_path)
        raise UnsupportedMediaTypeError(asset.metadata.mime_type)

    async def cleanup(self, generated_files: tuple[GeneratedMediaFile, ...]) -> None:
        await self._fallback.cleanup(generated_files)

    async def _pillow(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        try:
            return await self._fallback.generate(asset, source_path)
        except RuntimeError:  # Pillow missing from this build
            raise UnsupportedMediaTypeError(asset.metadata.mime_type) from None

    def _images(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        target = self._target_dir(asset.id)
        generated = []
        for label, max_side, kind, quality, fmt in IMAGE_OUTPUTS:
            ext = "webp" if fmt == "webp" else "jpg"
            output = target / f"{label}.{ext}"
            size = call_json(self._bridge, "thumbnail", str(source_path), str(output), max_side, quality, fmt)
            generated.append(_file(output, kind, f"{asset.id}-{label}.{ext}", size, thumbhash=max_side == 256))
        return tuple(generated)

    def _video(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        target = self._target_dir(asset.id)
        generated = []
        for label, max_side, kind, quality, fmt in VIDEO_OUTPUTS:
            ext = "webp" if fmt == "webp" else "jpg"
            output = target / f"{label}.{ext}"
            size = call_json(
                self._bridge, "videoFrame", str(source_path), str(output), max_side, quality, VIDEO_FRAME_AT_MS
            )
            generated.append(_file(output, kind, f"{asset.id}-{label}.{ext}", size, thumbhash=max_side == 256))
        return tuple(generated)

    def _pdf(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        target = self._target_dir(asset.id)
        generated = []
        for label, max_side, kind, fmt in PDF_OUTPUTS:
            ext = "webp" if fmt == "webp" else "jpg"
            output = target / f"{label}.{ext}"
            size = call_json(self._bridge, "pdfPage", str(source_path), str(output), 0, max_side)
            generated.append(_file(output, kind, f"{asset.id}-{label}.{ext}", size, thumbhash=max_side == 256))
        return tuple(generated)

    def _target_dir(self, asset_id: str) -> Path:
        target = self._cache_dir / asset_id
        target.mkdir(parents=True, exist_ok=True)
        return target


class BridgePDFPageRenderer:
    """`PDFPageRendererPort` for OCR: every page (up to `max_pages`) rendered by `PdfRenderer`."""

    def __init__(self, bridge: Any, output_dir: Path | str, *, max_pages: int = OCR_MAX_PAGES) -> None:
        self._bridge = bridge
        self._output_dir = Path(output_dir)
        self._max_pages = max_pages

    async def render_pages(self, *, asset_id: str, source_path: Path) -> tuple[PDFPageRender, ...]:
        return await asyncio.to_thread(self._render, asset_id, source_path)

    def _render(self, asset_id: str, source_path: Path) -> tuple[PDFPageRender, ...]:
        target = self._output_dir / asset_id
        if target.exists():
            shutil.rmtree(target)
        target.mkdir(parents=True, exist_ok=True)
        renders: list[PDFPageRender] = []
        page_count = 1
        index = 0
        while index < min(page_count, self._max_pages):
            output = target / f"page-{index + 1:04d}.jpg"
            info = call_json(self._bridge, "pdfPage", str(source_path), str(output), index, OCR_PAGE_MAX_SIDE)
            page_count = _int(info.get("page_count") if isinstance(info, dict) else None) or 1
            renders.append(PDFPageRender(page_number=index + 1, image_path=output))
            index += 1
        return tuple(renders)


@dataclass(frozen=True, slots=True)
class MediaMetadata:
    width: int | None = None
    height: int | None = None
    duration_ms: int | None = None
    taken_at: str | None = None
    orientation: int | None = None
    exif: dict[str, object] | None = None


class BridgeMediaMetadataReader:
    """`metadata(source, mime)`: dimensions (orientation applied), duration, capture time, and EXIF summary."""

    def __init__(self, bridge: Any) -> None:
        self._bridge = bridge

    async def read(self, source: str, mime_type: str) -> MediaMetadata:
        data = await asyncio.to_thread(call_json, self._bridge, "metadata", source, mime_type)
        if not isinstance(data, dict):
            return MediaMetadata()
        exif = data.get("exif")
        taken_at = data.get("taken_at")
        return MediaMetadata(
            width=_int(data.get("width")),
            height=_int(data.get("height")),
            duration_ms=_int(data.get("duration_ms")),
            taken_at=str(taken_at) if isinstance(taken_at, str) and taken_at else None,
            orientation=_int(data.get("orientation")),
            exif={key: value for key, value in exif.items() if value is not None} if isinstance(exif, dict) else None,
        )

    async def read_video_tags(self, path: Path) -> VideoTags | None:
        """`VideoTagReaderPort`: MediaMetadataRetriever's size (rotation applied), duration, and UTC date."""
        try:
            metadata = await self.read(str(path), "video/mp4")
        except Exception:  # noqa: BLE001 - unreadable video: capture time falls back to other evidence
            return None
        creation_utc = None
        if metadata.taken_at is not None:
            creation_utc, _ = parse_tag_datetime(metadata.taken_at)
        duration = metadata.duration_ms if metadata.duration_ms is not None and metadata.duration_ms > 0 else None
        return VideoTags(
            creation_utc=creation_utc,
            duration_ms=duration,
            width=metadata.width if metadata.width and metadata.width > 0 else None,
            height=metadata.height if metadata.height and metadata.height > 0 else None,
        )


def _file(path: Path, kind: BlobKind, filename: str, size: object, *, thumbhash: bool = False) -> GeneratedMediaFile:
    dimensions = size if isinstance(size, dict) else {}
    if not path.is_file():
        raise BridgeUnsupportedError("bridge produced no output")
    inline_hash = dimensions.get("thumbhash")
    resolved_hash: str | None = None
    if thumbhash:
        resolved_hash = inline_hash if isinstance(inline_hash, str) and inline_hash else thumbhash_of_file(path)
    mime_type = "image/webp" if path.suffix.lower() == ".webp" else "image/jpeg"
    return generated_file(
        path=path,
        kind=kind,
        filename=filename,
        mime_type=mime_type,
        width=_int(dimensions.get("width")),
        height=_int(dimensions.get("height")),
        thumbhash=resolved_hash,
    )


def _int(value: object) -> int | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    return int(value)
