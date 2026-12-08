"""Media adapters. Exports resolve lazily so that light modules such as `image_formats` import without SQLAlchemy
(the standalone `bento-ocr` bundle decodes OCR input through it and excludes SQLAlchemy)."""

from __future__ import annotations

from typing import TYPE_CHECKING

from bento.adapters.lazy_exports import lazy_exports

if TYPE_CHECKING:
    from bento.adapters.media.catalog import (
        BlobSourceMaterializer,
        LocalBlobPathResolver,
        SQLiteBlobRefCatalog,
        SQLiteThumbnailCatalog,
    )
    from bento.adapters.media.generator import LocalMediaGenerator
    from bento.adapters.media.metadata import LocalUploadMetadataExtractor
    from bento.adapters.media.video_tags import FfprobeVideoTagReader, VideoTagReaderPort, VideoTags

_EXPORTS = {
    "BlobSourceMaterializer": "catalog",
    "FfprobeVideoTagReader": "video_tags",
    "LocalBlobPathResolver": "catalog",
    "LocalMediaGenerator": "generator",
    "LocalUploadMetadataExtractor": "metadata",
    "SQLiteBlobRefCatalog": "catalog",
    "SQLiteThumbnailCatalog": "catalog",
    "VideoTagReaderPort": "video_tags",
    "VideoTags": "video_tags",
}

__all__ = [
    "BlobSourceMaterializer",
    "FfprobeVideoTagReader",
    "LocalBlobPathResolver",
    "LocalMediaGenerator",
    "LocalUploadMetadataExtractor",
    "SQLiteBlobRefCatalog",
    "SQLiteThumbnailCatalog",
    "VideoTagReaderPort",
    "VideoTags",
]


__getattr__ = lazy_exports(__name__, _EXPORTS)
