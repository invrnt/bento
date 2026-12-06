"""`asset_index` op fields (OCR text, embeddings) and the size cap that fits them into a sync op."""

from __future__ import annotations

import logging
from collections.abc import Mapping, Sequence
from typing import Any

from bento.domain.smart_search import legacy_space_id
from bento.domain.sync_codec import encode_vector
from bento.domain.vault import canonical_json

LOGGER = logging.getLogger("bento.sync.asset_index")

KIB = 1024
MAX_INDEX_OP_BYTES = 1024 * KIB
"""`asset_index` fields larger than this (canonical JSON) are cut down before they are recorded or published."""
MAX_INDEX_TEXT_BYTES = 512 * KIB
"""Encoded JSON budget of `ocr_text`, and separately of all `pdf_pages`, once a field set is cut down."""


def ocr_fields(*, ocr_text: str, pdf_pages: Sequence[tuple[int, str]], language: str | None) -> dict[str, Any]:
    return fit_index_fields(
        {
            "ocr_text": ocr_text,
            "pdf_pages": [{"page": int(page), "text": text} for page, text in pdf_pages],
            "language": language,
        }
    )


def fit_index_fields(fields: Mapping[str, Any], *, max_bytes: int = MAX_INDEX_OP_BYTES) -> dict[str, Any]:
    """`asset_index` fields that fit the sync op cap: OCR text beyond the text budget is left out."""
    fitted = dict(fields)
    if len(canonical_json(fitted)) <= max_bytes:
        return fitted
    embedding = fitted.get("embedding")
    if isinstance(embedding, Mapping) and "chunks" in embedding:
        # Peers that miss the extra chunks still get chunk 0 (`vector_b64_f32`).
        fitted["embedding"] = {key: value for key, value in embedding.items() if key != "chunks"}
        if len(canonical_json(fitted)) <= max_bytes:
            LOGGER.info("Left the extra embedding chunks out of an asset_index op to fit the sync size cap")
            return fitted
    budget = min(MAX_INDEX_TEXT_BYTES, max_bytes // 2)
    if isinstance(fitted.get("ocr_text"), str):
        fitted["ocr_text"] = _cut_text(fitted["ocr_text"], budget)
    if isinstance(fitted.get("pdf_pages"), list):
        fitted["pdf_pages"] = _cut_pages(fitted["pdf_pages"], budget)
    LOGGER.info("Cut the OCR text of an asset_index op to the sync size cap")
    return fitted


def _encoded_size(value: Any) -> int:
    return len(canonical_json(value))


def _cut_text(text: str, budget: int) -> str:
    """Longest prefix whose JSON string (quotes included) takes at most `budget` bytes."""
    if _encoded_size(text) <= budget:
        return text
    low, high = 0, min(len(text), budget)
    while low < high:
        middle = (low + high + 1) // 2
        if _encoded_size(text[:middle]) <= budget:
            low = middle
        else:
            high = middle - 1
    return text[:low]


def _cut_pages(pages: list[Any], budget: int) -> list[Any]:
    kept: list[Any] = []
    used = 2  # the list brackets
    for page in pages:
        size = _encoded_size(page) + (1 if kept else 0)
        if used + size <= budget:
            kept.append(page)
            used += size
            continue
        if isinstance(page, dict) and isinstance(page.get("text"), str):
            empty = {**page, "text": ""}
            room = budget - used - (_encoded_size(empty) + (1 if kept else 0))
            if room > 0:
                kept.append({**page, "text": _cut_text(page["text"], room + 2)})
        break
    return kept


def embedding_fields(
    *,
    provider: str,
    dimensions: int,
    vector: Sequence[float],
    space: str | None = None,
    chunks: Sequence[Sequence[float]] | None = None,
    pages: Sequence[int | None] | None = None,
) -> dict[str, Any]:
    """The synced embedding of an asset in one space.

    `space` is the embedding space id (`legacy:<provider>/<dims>` when the caller predates spaces). Peers index the
    vectors only when it equals their active space. `vector_b64_f32` is the first chunk, for peers that read one
    vector; `chunks` (when there is more than one) carries every chunk with its page.
    """
    embedding: dict[str, Any] = {
        "provider": provider,
        "dimensions": int(dimensions),
        "space": space or legacy_space_id(provider, int(dimensions)),
        "vector_b64_f32": encode_vector(chunks[0] if chunks else vector),
    }
    if chunks is not None and len(chunks) > 1:
        page_list = list(pages or ())
        embedding["chunks"] = [
            {
                "chunk_no": index,
                "page": page_list[index] if index < len(page_list) else None,
                "vector_b64_f32": encode_vector(chunk),
            }
            for index, chunk in enumerate(chunks)
        ]
    return {"embedding": embedding}
