"""`GET /assets/{id}/content`: decrypted, range-capable streaming of an asset's original; `GET /assets/{id}/motion`:
the same for the video trailing a Motion Photo."""

from __future__ import annotations

import uuid
from collections.abc import AsyncIterator
from urllib.parse import quote

from fastapi import APIRouter, Request, Response
from fastapi.responses import JSONResponse, StreamingResponse

from bento.application.content import AssetContentService, ContentSource
from bento.domain.assets import MediaSubtype
from bento.domain.errors import AssetNotFoundError, DomainError
from bento.domain.file_io import IO_CHUNK_BYTES
from bento.infrastructure.storage_pipeline import StoragePipelineComponents, get_storage_pipeline

router = APIRouter()

CONTENT_SECURITY_POLICY = "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; sandbox"
# Sent on every response that carries user file bytes, so a crafted file can never run as a page on the API origin.
FILE_HARDENING_HEADERS = {"Content-Security-Policy": CONTENT_SECURITY_POLICY, "X-Content-Type-Options": "nosniff"}


class RangeNotSatisfiableError(ValueError):
    pass


def parse_byte_range(header: str | None, size: int) -> tuple[int, int] | None:
    """Inclusive `(start, end)` of a single `bytes=` range, or None to serve the whole file.

    Other units and multi-range requests are ignored (full response). Malformed or unsatisfiable byte ranges
    raise `RangeNotSatisfiableError` (416).
    """
    if header is None:
        return None
    unit, _, spec = header.strip().partition("=")
    if unit.strip().lower() != "bytes":
        return None
    spec = spec.strip()
    if "," in spec:
        return None
    first, separator, last = (part.strip() for part in spec.partition("-"))
    if not separator or (first and not first.isdigit()) or (last and not last.isdigit()) or not (first or last):
        raise RangeNotSatisfiableError(spec)
    if not first:
        suffix = int(last)
        if suffix == 0 or size == 0:
            raise RangeNotSatisfiableError(spec)
        return max(0, size - suffix), size - 1
    start = int(first)
    end = int(last) if last else size - 1
    if end < start or start >= size:
        raise RangeNotSatisfiableError(spec)
    return start, min(end, size - 1)


def inline_disposition(filename: str) -> str:
    fallback = "".join(ch if 32 <= ord(ch) < 127 and ch not in '"\\;' else "_" for ch in filename) or "file"
    return f"inline; filename=\"{fallback}\"; filename*=UTF-8''{quote(filename, safe='')}"


def pipeline(request: Request) -> StoragePipelineComponents:
    override = getattr(request.app.state, "storage_pipeline", None)
    if override is not None:
        return override
    return get_storage_pipeline(request.app.state.settings)


def error_response(request: Request, error: DomainError) -> JSONResponse:
    request_id = request.headers.get("x-request-id") or uuid.uuid4().hex
    return JSONResponse(
        status_code=_status_code(error),
        content={
            "error": {"code": error.code, "message": error.message, "details": error.details, "request_id": request_id}
        },
    )


def _status_code(error: DomainError) -> int:
    if error.code.endswith("_not_found") and error.code != "vault_not_found":
        return 404
    if error.code in {"settings_source_locked", "settings_revision_conflict", "duplicate_asset"}:
        return 409
    if error.code == "unsupported_media_type":
        return 415
    if error.code in {
        "storage_unavailable",
        "vault_locked",
        "vault_not_found",
        "telegram_not_authorized",
        "telegram_flood_wait",
    }:
        return 503
    if error.code == "integrity_failed":
        return 502
    return 400


@router.head("/assets/{asset_id}/content", response_model=None, include_in_schema=False)
@router.get("/assets/{asset_id}/content", response_model=None)
async def asset_content(asset_id: str, request: Request) -> Response:
    try:
        content = pipeline(request).content
        source = await content.open_original(asset_id)
    except DomainError as exc:
        return error_response(request, exc)
    return await _range_response(
        request,
        content,
        source,
        base=0,
        size=source.size_bytes,
        media_type=source.asset.metadata.mime_type,
        filename=source.asset.filename,
    )


@router.head("/assets/{asset_id}/motion", response_model=None, include_in_schema=False)
@router.get("/assets/{asset_id}/motion", response_model=None)
async def asset_motion_video(asset_id: str, request: Request) -> Response:
    """The MP4 trailing a Motion Photo's original (its last `motion_video_bytes`), range-capable; 404 otherwise."""
    try:
        content = pipeline(request).content
        source = await content.open_original(asset_id)
        metadata = source.asset.metadata
        length = metadata.motion_video_bytes or 0
        if metadata.media_subtype != MediaSubtype.MOTION_PHOTO or length <= 0 or length > source.size_bytes:
            raise AssetNotFoundError(asset_id)
    except DomainError as exc:
        return error_response(request, exc)
    stem = source.asset.filename.rsplit(".", 1)[0] or "motion"
    return await _range_response(
        request,
        content,
        source,
        base=source.size_bytes - length,
        size=length,
        media_type="video/mp4",
        filename=f"{stem}.mp4",
    )


async def _range_response(
    request: Request,
    content: AssetContentService,
    source: ContentSource,
    *,
    base: int,
    size: int,
    media_type: str,
    filename: str,
) -> Response:
    """Serves `size` bytes of `source` starting at `base`, honouring a single `Range` relative to that window."""
    headers = {
        "Accept-Ranges": "bytes",
        "Cache-Control": "private, no-store",
        "Content-Disposition": inline_disposition(filename),
        **FILE_HARDENING_HEADERS,
    }
    try:
        byte_range = parse_byte_range(request.headers.get("range"), size)
    except RangeNotSatisfiableError:
        return Response(status_code=416, headers={"Content-Range": f"bytes */{size}", "Accept-Ranges": "bytes"})
    status = 200
    start, end = 0, size - 1
    if byte_range is not None:
        start, end = byte_range
        status = 206
        headers["Content-Range"] = f"bytes {start}-{end}/{size}"
    length = max(0, end - start + 1)
    headers["Content-Length"] = str(length)
    if request.method == "HEAD" or length == 0:
        return Response(status_code=status, headers=headers, media_type=media_type)
    try:
        first = await content.read_source_range(source, base + start, min(IO_CHUNK_BYTES, length))
    except DomainError as exc:
        return error_response(request, exc)
    return StreamingResponse(
        _stream(content, source, first, base + start, length),
        status_code=status,
        headers=headers,
        media_type=media_type,
    )


async def _stream(
    content: AssetContentService, source: ContentSource, first: bytes, start: int, length: int
) -> AsyncIterator[bytes]:
    yield first
    position = start + len(first)
    remaining = length - len(first)
    while remaining > 0 and first:
        chunk = await content.read_source_range(source, position, min(IO_CHUNK_BYTES, remaining))
        if not chunk:
            break
        yield chunk
        position += len(chunk)
        remaining -= len(chunk)
