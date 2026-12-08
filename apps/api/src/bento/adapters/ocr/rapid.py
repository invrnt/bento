from __future__ import annotations

import asyncio
import hashlib
import json
import subprocess
from collections.abc import Iterable
from pathlib import Path
from typing import Any

from bento.adapters.child_processes import child_environment
from bento.adapters.ocr.image_input import (
    HELPER_UNSUPPORTED_EXIT_CODE,
    UNIDENTIFIED_MEDIA_TYPE,
    ensure_ocr_image_format,
    load_ocr_image,
)
from bento.adapters.runtime.addon_manager import resolve_ocr_binary
from bento.domain.errors import UnsupportedMediaTypeError
from bento.domain.indexing import OCRBlock


class RapidOCRAdapter:
    def __init__(
        self,
        *,
        params: dict[str, object] | None = None,
        config_path: str | None = None,
        data_dir: Path | None = None,
        binary: Path | None = None,
    ) -> None:
        self._params = params
        self._config_path = config_path
        self._data_dir = data_dir
        self._binary = binary
        self._engine: Any | None = None

    async def is_enabled(self) -> bool:
        try:
            self._load_engine()
            return True
        except ModuleNotFoundError:
            return self._resolve_helper() is not None

    async def extract_text(self, asset_id: str, source_ref: str) -> tuple[OCRBlock, ...]:
        try:
            engine = self._load_engine()
        except ModuleNotFoundError:
            helper = self._resolve_helper()
            if helper is None:
                raise
            await asyncio.to_thread(ensure_ocr_image_format, source_ref)
            return await asyncio.to_thread(self._extract_via_helper, helper, asset_id, source_ref)
        result = await asyncio.to_thread(_recognize, engine, source_ref)
        return tuple(
            OCRBlock(
                id=_block_id(asset_id, source_ref, index),
                asset_id=asset_id,
                text=text,
                confidence=confidence,
            )
            for index, (text, confidence) in enumerate(_result_lines(result))
            if text.strip()
        )

    def _resolve_helper(self) -> Path | None:
        if self._binary is not None and self._binary.is_file():
            return self._binary
        return resolve_ocr_binary(self._data_dir)

    def _extract_via_helper(self, helper: Path, asset_id: str, source_ref: str) -> tuple[OCRBlock, ...]:
        completed = subprocess.run(
            [str(helper), str(source_ref)],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            env=child_environment(),
            timeout=120,
            check=False,
        )
        if completed.returncode == HELPER_UNSUPPORTED_EXIT_CODE:
            raise UnsupportedMediaTypeError(UNIDENTIFIED_MEDIA_TYPE)
        if completed.returncode != 0:
            raise RuntimeError(f"bento-ocr exited with code {completed.returncode}")
        payload = json.loads(completed.stdout or "{}")
        raw_lines = payload.get("lines") if isinstance(payload, dict) else []
        blocks: list[OCRBlock] = []
        if isinstance(raw_lines, list):
            for index, item in enumerate(raw_lines):
                if not isinstance(item, dict):
                    continue
                text = str(item.get("text") or "")
                if not text.strip():
                    continue
                conf = item.get("confidence")
                confidence = float(conf) if isinstance(conf, (int, float)) else None
                blocks.append(
                    OCRBlock(
                        id=_block_id(asset_id, source_ref, index),
                        asset_id=asset_id,
                        text=text,
                        confidence=confidence,
                    )
                )
        return tuple(blocks)

    def _load_engine(self) -> Any:
        if self._engine is None:
            from rapidocr import RapidOCR

            kwargs: dict[str, object] = {}
            if self._params is not None:
                kwargs["params"] = self._params
            if self._config_path is not None:
                kwargs["config_path"] = self._config_path
            self._engine = RapidOCR(**kwargs)
        return self._engine


def _recognize(engine: Any, source_ref: str) -> Any:
    """Run RapidOCR on the allowlist-decoded image, never on the path (its loader opens any Pillow format)."""
    return engine(load_ocr_image(source_ref))


def _result_lines(result: Any) -> tuple[tuple[str, float | None], ...]:
    txts = getattr(result, "txts", None)
    scores = getattr(result, "scores", None)
    if txts is not None:
        return tuple((str(text), _score_at(scores, index)) for index, text in enumerate(txts))

    rec_res = getattr(result, "rec_res", None)
    if rec_res is not None:
        return _pairs_from_iterable(rec_res)

    if isinstance(result, tuple) and result:
        first = result[0]
        if hasattr(first, "txts"):
            return _result_lines(first)
        if isinstance(first, Iterable):
            return _pairs_from_iterable(first)

    if isinstance(result, Iterable) and not isinstance(result, (str, bytes)):
        return _pairs_from_iterable(result)
    return ()


def _pairs_from_iterable(values: Iterable[object]) -> tuple[tuple[str, float | None], ...]:
    lines: list[tuple[str, float | None]] = []
    for value in values:
        if isinstance(value, (str, bytes)):
            lines.append((str(value), None))
            continue
        if isinstance(value, Iterable):
            items = list(value)
            text = next((item for item in items if isinstance(item, str)), None)
            score = next((item for item in reversed(items) if isinstance(item, int | float)), None)
            if text is not None:
                lines.append((text, float(score) if score is not None else None))
    return tuple(lines)


def _score_at(scores: object, index: int) -> float | None:
    if scores is None:
        return None
    try:
        value = scores[index]  # type: ignore[index]
    except (IndexError, TypeError, KeyError):
        return None
    return float(value) if isinstance(value, int | float) else None


def _block_id(asset_id: str, source_ref: str, index: int) -> str:
    digest = hashlib.sha1(f"{asset_id}:{source_ref}:{index}".encode(), usedforsecurity=False).hexdigest()[:16]
    return f"ocr_{digest}"
