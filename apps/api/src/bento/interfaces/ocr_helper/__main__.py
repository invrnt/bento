"""Standalone `bento-ocr` helper binary for the downloadable OCR addon.

Accepts an image path as argv[1] and prints JSON `{"lines": [{"text": "...", "confidence": 0.99}]}`
to stdout. The image is decoded through Bento's format allowlist (`bento.adapters.ocr.image_input`) before RapidOCR
sees it; any other format prints `{"error": "unsupported_image"}` and exits with `HELPER_UNSUPPORTED_EXIT_CODE`. Built into a standalone PyInstaller bundle (`apps/api/packaging/bento-ocr.spec`) so the
base Bento app stays slim without shipping RapidOCR/OpenCV/onnxruntime/numpy.
"""

from __future__ import annotations

import contextlib
import io
import json
import sys
from pathlib import Path


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if not args or args[0] in ("-h", "--help"):
        print("usage: bento-ocr [--check | <image_path>]", file=sys.stderr)  # noqa: T201 - CLI stderr usage
        return 0
    if args[0] == "--check":
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            from rapidocr import RapidOCR

            RapidOCR()
        print(json.dumps({"status": "ok"}))  # noqa: T201 - CLI stdout JSON protocol
        return 0
    image_path = Path(args[0])
    if not image_path.is_file():
        print(json.dumps({"error": "file_not_found", "lines": []}))  # noqa: T201 - CLI stdout JSON protocol
        return 2
    from bento.adapters.ocr.image_input import HELPER_UNSUPPORTED_EXIT_CODE, load_ocr_image
    from bento.domain.errors import UnsupportedMediaTypeError

    try:
        image = load_ocr_image(image_path)
    except UnsupportedMediaTypeError:
        print(json.dumps({"error": "unsupported_image", "lines": []}))  # noqa: T201 - CLI stdout JSON protocol
        return HELPER_UNSUPPORTED_EXIT_CODE
    with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
        from rapidocr import RapidOCR

        engine = RapidOCR()
        result = engine(image)
    lines: list[dict[str, object]] = []
    txts = getattr(result, "txts", None)
    scores = getattr(result, "scores", None)
    if txts is not None:
        for idx, text in enumerate(txts):
            score = None
            if scores is not None and idx < len(scores):
                try:
                    score = float(scores[idx])
                except (TypeError, ValueError):
                    score = None
            text_str = str(text)
            if text_str.strip():
                lines.append({"text": text_str, "confidence": score})
    print(json.dumps({"lines": lines}, ensure_ascii=False))  # noqa: T201 - CLI stdout JSON protocol
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
