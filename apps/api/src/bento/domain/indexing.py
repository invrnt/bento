from __future__ import annotations

import hashlib
import json
from collections.abc import Iterable
from dataclasses import dataclass
from enum import StrEnum

from bento.domain.asset_sources import AssetSourceKind
from bento.domain.assets import Asset, AssetOrigin


class IndexProviderState(StrEnum):
    DISABLED = "disabled"
    PENDING = "pending"
    READY = "ready"
    FAILED = "failed"


@dataclass(frozen=True, slots=True)
class OCRBlock:
    id: str
    asset_id: str
    text: str
    page_number: int | None = None
    confidence: float | None = None


def ocr_block_id(asset_id: str, source_ref: str, index: int) -> str:
    """Stable id of the `index`-th OCR block read from `source_ref`, so re-running OCR overwrites the same rows."""
    digest = hashlib.sha1(f"{asset_id}:{source_ref}:{index}".encode(), usedforsecurity=False).hexdigest()[:16]
    return f"ocr_{digest}"


@dataclass(frozen=True, slots=True)
class EmbeddingRecord:
    id: str
    asset_id: str
    provider: str
    vector_ref: str
    dimensions: int


@dataclass(frozen=True, slots=True)
class PDFPage:
    id: str
    asset_id: str
    page_number: int
    text: str | None = None


@dataclass(frozen=True, slots=True)
class VideoSegment:
    id: str
    asset_id: str
    start_ms: int
    end_ms: int


# Document text extraction (no OCR): plain text files and the text layer of PDFs -------------------------------

TEXT_EXTRACTION_MIME_TYPES = frozenset({"text/plain", "text/markdown", "text/csv", "application/pdf"})
"""MIME types whose text is read directly. Everything else (images, scanned pages) needs OCR."""
MAX_TEXT_FILE_BYTES = 4 * 1024 * 1024
"""Bytes read from a plain text file; the rest of a bigger file is not indexed."""
MAX_TEXT_LAYER_PAGES = 500
"""PDF pages whose text layer is read, first pages first."""
MAX_DOCUMENT_TEXT_CHARS = 2_000_000
"""Characters kept per document after extraction (FTS and the embedding text read from these)."""
MIN_TEXT_LAYER_CHARS_PER_PAGE = 16
"""Below this many non-blank characters per page on average, a PDF's text layer counts as near-empty (a scan
with page numbers or a stamp): OCR, when enabled, reads the pages instead."""


@dataclass(frozen=True, slots=True)
class ExtractedPage:
    """Text read from a document without OCR. `page_number` is 1-based for PDFs and None for plain text."""

    text: str
    page_number: int | None = None


@dataclass(frozen=True, slots=True)
class ExtractedText:
    pages: tuple[ExtractedPage, ...] = ()
    pages_read: int = 0
    """Pages looked at (PDFs), including blank ones; 1 for a plain text file."""
    truncated: bool = False

    @property
    def text(self) -> str:
        return "\n".join(page.text for page in self.pages if page.text.strip())

    @property
    def visible_chars(self) -> int:
        return sum(len("".join(page.text.split())) for page in self.pages)

    @property
    def empty(self) -> bool:
        return self.visible_chars == 0


def normalized_mime_type(mime_type: str) -> str:
    """`Text/Plain; charset=utf-8` -> `text/plain`."""
    return mime_type.split(";", 1)[0].strip().lower()


def supports_text_extraction(mime_type: str) -> bool:
    return normalized_mime_type(mime_type) in TEXT_EXTRACTION_MIME_TYPES


def usable_text_layer(extracted: ExtractedText) -> bool:
    """Whether a PDF's text layer is real text rather than near-empty: then OCR is not needed for it."""
    if extracted.empty:
        return False
    return extracted.visible_chars >= MIN_TEXT_LAYER_CHARS_PER_PAGE * max(1, extracted.pages_read)


def cap_extracted_pages(
    pages: list[ExtractedPage], *, max_chars: int = MAX_DOCUMENT_TEXT_CHARS
) -> tuple[tuple[ExtractedPage, ...], bool]:
    """Keep pages in order until `max_chars` characters; returns the kept pages and whether text was cut."""
    kept: list[ExtractedPage] = []
    budget = max_chars
    for page in pages:
        if budget <= 0:
            return tuple(kept), True
        if len(page.text) > budget:
            kept.append(ExtractedPage(text=page.text[:budget], page_number=page.page_number))
            return tuple(kept), True
        kept.append(page)
        budget -= len(page.text)
    return tuple(kept), False


# Peer-device indexing eligibility & enriched asset metadata text ---------------------------------------------

PEER_INDEXABLE_SOURCE_KINDS: frozenset[AssetSourceKind] = frozenset(
    {
        AssetSourceKind.PHONE_FOLDER,
        AssetSourceKind.FOLDER_BACKUP,
        AssetSourceKind.UPLOAD,
        AssetSourceKind.SHARE,
    }
)
"""Synced `asset_sources.kind` values proving a peer asset is the person's own device file (never Telegram)."""


def can_index_asset(
    asset: Asset,
    source_kinds: Iterable[AssetSourceKind] = (),
    *,
    allow_peer_assets: bool = False,
) -> bool:
    """Whether this device may run OCR or embeddings on `asset` (fail-closed Telegram ToS guard).

    - Local assets (`origin is not None`) keep the strict `origin is AssetOrigin.DEVICE` rule: `telegram_inbox`
      and `telegram_import` are always rejected.
    - Peer assets (`origin is None`) are allowed only when `allow_peer_assets` is True AND `source_kinds` proves
      at least one non-Telegram device source. Assets with no sources or only `telegram` are rejected.
    """
    if asset.origin is not None:
        return asset.origin is AssetOrigin.DEVICE
    if not allow_peer_assets:
        return False
    return any(kind in PEER_INDEXABLE_SOURCE_KINDS for kind in source_kinds)


@dataclass(frozen=True, slots=True)
class AssetIndexingMetadata:
    """Supplemental catalog context embedded alongside an asset's own metadata and OCR text."""

    folder_name: str | None = None
    album_titles: tuple[str, ...] = ()
    source_labels: tuple[str, ...] = ()
    source_bucket_kinds: tuple[str, ...] = ()


_BUCKET_LABELS: dict[str, str] = {
    "camera": "Cámara",
    "screenshots": "Capturas de pantalla",
    "messaging": "Mensajes",
    "social": "Redes sociales",
    "downloads": "Descargas",
}

_SUBTYPE_LABELS: dict[str, str] = {
    "screenshot": "Captura de pantalla",
    "screen_recording": "Grabación de pantalla",
    "panorama": "Panorámica",
    "motion_photo": "Foto en movimiento",
    "burst": "Ráfaga",
}


def format_asset_metadata_text(asset: Asset, context: AssetIndexingMetadata | None = None) -> str:
    """Readable metadata summary for semantic embeddings (especially photos with little or no OCR text)."""
    parts: list[str] = []
    seen: set[str] = set()

    def add(value: str | None) -> None:
        if not value:
            return
        cleaned = " ".join(value.split()).strip()
        if not cleaned:
            return
        key = cleaned.casefold()
        if key not in seen:
            seen.add(key)
            parts.append(cleaned)

    add(asset.filename)
    add(asset.metadata.original_filename)

    if asset.metadata.taken_local:
        add(asset.metadata.taken_local[:10])
    elif asset.metadata.taken_at is not None:
        add(asset.metadata.taken_at.date().isoformat())

    if asset.metadata.media_subtype is not None:
        subtype = asset.metadata.media_subtype.value
        add(_SUBTYPE_LABELS.get(subtype, subtype))

    if context is not None:
        add(context.folder_name)
        for title in context.album_titles:
            add(title)
        for label in context.source_labels:
            add(label)
        for bucket in context.source_bucket_kinds:
            add(_BUCKET_LABELS.get(bucket, bucket))

    camera = " ".join(p for p in (asset.metadata.camera_make, asset.metadata.camera_model) if p)
    add(camera)

    add(asset.metadata.mime_type)
    if asset.metadata.exif:
        add(json.dumps(dict(asset.metadata.exif), ensure_ascii=False, sort_keys=True))

    return " ".join(parts)
