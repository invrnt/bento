"""OCR adapters. Exports resolve lazily so that `image_input` imports without SQLAlchemy (the `bento-ocr` bundle
decodes its input through it)."""

from __future__ import annotations

from typing import TYPE_CHECKING

from bento.adapters.lazy_exports import lazy_exports

if TYPE_CHECKING:
    from bento.adapters.ocr.disabled import DisabledOCRAdapter
    from bento.adapters.ocr.mock import MockOCRAdapter
    from bento.adapters.ocr.pdf import Pypdfium2PDFPageRenderer
    from bento.adapters.ocr.rapid import RapidOCRAdapter
    from bento.adapters.ocr.sqlite_pages import SQLiteOCRCompletionStore, SQLitePDFPageTextCatalog

_EXPORTS = {
    "DisabledOCRAdapter": "disabled",
    "MockOCRAdapter": "mock",
    "Pypdfium2PDFPageRenderer": "pdf",
    "RapidOCRAdapter": "rapid",
    "SQLiteOCRCompletionStore": "sqlite_pages",
    "SQLitePDFPageTextCatalog": "sqlite_pages",
}

__all__ = [
    "DisabledOCRAdapter",
    "MockOCRAdapter",
    "Pypdfium2PDFPageRenderer",
    "RapidOCRAdapter",
    "SQLiteOCRCompletionStore",
    "SQLitePDFPageTextCatalog",
]

__getattr__ = lazy_exports(__name__, _EXPORTS)
