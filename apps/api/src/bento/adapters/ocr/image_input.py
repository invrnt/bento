"""OCR input decoding through the image allowlist (SEC-02, `bento.adapters.media.image_formats`).

RapidOCR's own loader calls `Image.open(path)` with every Pillow plugin enabled, so a PSD, EPS, ICNS or FLI file
labelled as an image would reach the parsers Bento deliberately excludes. The OCR adapter and the `bento-ocr` helper
therefore decode the file here and hand RapidOCR the decoded image: full resolution (OCR quality is unchanged),
EXIF orientation applied (what RapidOCR did itself), and a pixel mode its loader handles.

Imported by the standalone `bento-ocr` bundle, which excludes SQLAlchemy and FastAPI: keep the imports light.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

from bento.adapters.media.image_formats import open_formats
from bento.domain.errors import UnsupportedMediaTypeError

UNIDENTIFIED_MEDIA_TYPE = "application/octet-stream"
# `bento-ocr` exit code (and `{"error": "unsupported_image"}`) for a file no allowlisted decoder identifies.
HELPER_UNSUPPORTED_EXIT_CODE = 3
# Modes RapidOCR's loader turns into BGR itself (transparency is blended onto a contrasting background there).
_RAPIDOCR_MODES = frozenset({"RGB", "RGBA", "L", "LA"})


def ensure_ocr_image_format(path: str | Path) -> None:
    """Raise `UnsupportedMediaTypeError` unless an allowlisted Pillow plugin identifies `path` (header only)."""
    from PIL import Image, UnidentifiedImageError

    try:
        with Image.open(path, formats=open_formats()):
            pass
    except UnidentifiedImageError as exc:
        raise UnsupportedMediaTypeError(UNIDENTIFIED_MEDIA_TYPE) from exc


def load_ocr_image(path: str | Path) -> Any:
    """The full-resolution, EXIF-oriented Pillow image of `path`, decoded only by an allowlisted plugin."""
    from PIL import Image, ImageOps, UnidentifiedImageError

    try:
        with Image.open(path, formats=open_formats()) as opened:
            image = ImageOps.exif_transpose(opened)  # loads the pixels and returns a new image
    except UnidentifiedImageError as exc:
        raise UnsupportedMediaTypeError(UNIDENTIFIED_MEDIA_TYPE) from exc
    if image.mode in _RAPIDOCR_MODES:
        return image
    has_alpha = image.mode.endswith(("A", "a")) or "transparency" in image.info
    return image.convert("RGBA" if has_alpha else "RGB")
