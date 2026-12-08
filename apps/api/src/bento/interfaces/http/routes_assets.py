"""Assets: upload, detail, download, thumbnails and previews, offline pinning, local storage usage and deletion."""

from __future__ import annotations

import tempfile
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from fastapi import APIRouter, Request, Response
from fastapi.responses import FileResponse, JSONResponse
from pydantic import BaseModel
from starlette.datastructures import UploadFile

from bento.application.ingestion import UploadedAssetFile
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.assets import AssetMode
from bento.domain.errors import AssetNotFoundError, DomainError, ValidationFailedError
from bento.domain.photo_layout import Placement
from bento.domain.spaces import resolve_space
from bento.domain.storage import BlobKind, BlobRef, StorageBackend
from bento.interfaces.http.routes_common import (
    AssetResponse,
    _apply_local_states,
    _asset_dependencies,
    _asset_response,
    _check_parent_space,
    _data_dir,
    _domain_error_response,
    _photo_details,
    _product_dependencies,
    _settings,
)
from bento.interfaces.http.routes_content import FILE_HARDENING_HEADERS
from bento.interfaces.http.routes_content import pipeline as storage_pipeline

router = APIRouter()


class OfflinePinResponse(BaseModel):
    asset_id: str
    pinned: bool
    downloading: bool = False


class LocalStorageResponse(BaseModel):
    cache_bytes: int
    cache_files: int
    pinned_bytes: int
    pinned_count: int
    cache_limit_bytes: int
    thumbs_bytes: int


@router.post("/assets/upload", response_model=AssetResponse)
async def upload_asset(request: Request, response: Response) -> AssetResponse | JSONResponse:
    """Multipart `file`, optional `folder_id`, `space_id` (the folder's space, else `personal`), `mode`,
    `file_mtime_ms` (epoch ms of the picked file) and `source_kind` (`upload` | `share`). A live duplicate is
    returned as is (`X-Bento-Duplicate: true`)."""
    try:
        form = await request.form()
        upload = form.get("file")
        if not isinstance(upload, UploadFile):
            raise ValidationFailedError("Multipart field 'file' is required")
        folder_id = _optional_form_value(form.get("folder_id"))
        requested_space = _optional_form_value(form.get("space_id"))
        space_id = resolve_space(requested_space)
        if requested_space is not None and folder_id is not None:
            await _check_parent_space(_product_dependencies(request), space_id, folder_id=folder_id)
        mode = _optional_asset_mode(form.get("mode"))
        file_mtime = _optional_epoch_ms(form.get("file_mtime_ms"))
        source = _upload_source(request, form.get("source_kind"))
        temp_path = await _save_upload_file(upload, _data_dir(_settings(request)) / "cache" / "uploads")
        try:
            result = await _asset_dependencies(request).ingestion.upload_file(
                UploadedAssetFile(
                    source_path=temp_path,
                    original_filename=upload.filename or "upload",
                    declared_mime_type=upload.content_type,
                    folder_id=folder_id,
                    mode=mode,
                    file_mtime=file_mtime,
                    source=source,
                    # A folder chosen by the person is MANUAL; without one the layout rule decides (photo mode: AUTO).
                    placement=Placement.MANUAL if folder_id is not None else None,
                )
            )
        finally:
            temp_path.unlink(missing_ok=True)
            await upload.close()
        response.headers["X-Bento-Duplicate"] = "true" if result.duplicate else "false"
        return _apply_local_states(request, [_asset_response(result.asset, duplicate=result.duplicate)])[0]
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/assets/{asset_id}", response_model=AssetResponse)
async def asset_detail(asset_id: str, request: Request) -> AssetResponse | JSONResponse:
    try:
        asset = await _asset_dependencies(request).files.get_asset(asset_id)
        return _apply_local_states(request, [_asset_response(asset)])[0]
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/assets/{asset_id}/download", response_model=None)
async def download_asset(asset_id: str, request: Request) -> FileResponse | JSONResponse:
    try:
        dependencies = _asset_dependencies(request)
        asset_file = await dependencies.files.original_file(asset_id)
        return await _file_response(
            request,
            asset_file.blob_ref,
            media_type=asset_file.asset.metadata.mime_type,
            filename=asset_file.asset.filename,
        )
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/assets/{asset_id}/thumbnail", response_model=None)
async def asset_thumbnail(asset_id: str, request: Request, size: int | None = None) -> Response | JSONResponse:
    """Also serves thumbnails of trashed assets (the trash lists them).

    `size` (256, 512, 1024; defaults to 256): serves from an encrypted `.tpack` bundle when available for 256 px,
    otherwise the nearest resolvable thumbnail not smaller than requested (else the largest), with an `ETag` and
    an immutable cache lifetime."""
    try:
        effective_size = DEFAULT_THUMBNAIL_SIZE if size is None else size
        if effective_size not in THUMBNAIL_SIZES:
            raise ValidationFailedError(
                "Unsupported thumbnail size", {"size": effective_size, "allowed": list(THUMBNAIL_SIZES)}
            )
        cache_control = "private, max-age=31536000, immutable"
        if_none_match = [value.strip() for value in request.headers.get("if-none-match", "").split(",")]
        if effective_size == DEFAULT_THUMBNAIL_SIZE:
            packed = await storage_pipeline(request).pack_reader.read_thumbnail(asset_id)
            if packed is not None:
                etag = f'"{packed.etag}"'
                if etag in if_none_match:
                    return Response(status_code=304, headers={"ETag": etag, "Cache-Control": cache_control})
                return Response(
                    content=packed.data,
                    media_type=packed.mime_type,
                    headers={"ETag": etag, "Cache-Control": cache_control, **FILE_HARDENING_HEADERS},
                )
        blob_ref = _photo_details(request).thumbnail_for_size(asset_id, effective_size)
        if blob_ref is None:
            blob_ref = await storage_pipeline(request).blob_refs.latest_for_asset(asset_id, BlobKind.THUMBNAIL)
        if blob_ref is None:
            raise AssetNotFoundError(asset_id)
        etag = f'"{blob_ref.id}"'
        if etag in if_none_match:
            return Response(status_code=304, headers={"ETag": etag, "Cache-Control": cache_control})
        response = await _file_response(request, blob_ref, media_type=_blob_media_type(blob_ref))
        response.headers["ETag"] = etag
        response.headers["Cache-Control"] = cache_control
        return response
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.put("/assets/{asset_id}/offline", status_code=202, response_model=OfflinePinResponse)
async def pin_asset_offline(asset_id: str, request: Request) -> OfflinePinResponse | JSONResponse:
    """ "Disponible sin conexión": keep the original on this device, excluded from cache eviction."""
    try:
        components = storage_pipeline(request)
        asset_file = await _asset_dependencies(request).files.original_file(asset_id)
        blob_ref = asset_file.blob_ref
        if blob_ref.backend == StorageBackend.LOCAL:
            return OfflinePinResponse(asset_id=asset_id, pinned=True)  # never uploaded: already local, never evicted
        if await components.cache.set_pinned(blob_ref.id, True):
            return OfflinePinResponse(asset_id=asset_id, pinned=True)
        _start_pinned_download(request, blob_ref)
        return OfflinePinResponse(asset_id=asset_id, pinned=False, downloading=True)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.delete("/assets/{asset_id}/offline", response_model=OfflinePinResponse)
async def unpin_asset_offline(asset_id: str, request: Request) -> OfflinePinResponse | JSONResponse:
    try:
        asset_file = await _asset_dependencies(request).files.original_file(asset_id)
        await storage_pipeline(request).cache.set_pinned(asset_file.blob_ref.id, False)
        return OfflinePinResponse(asset_id=asset_id, pinned=False)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/storage/local", response_model=LocalStorageResponse)
async def local_storage(request: Request) -> LocalStorageResponse | JSONResponse:
    try:
        components = storage_pipeline(request)
        cached = await components.cache.evictable_usage()
        pinned = await components.cache.pinned_usage()
        return LocalStorageResponse(
            cache_bytes=cached.bytes,
            cache_files=cached.files,
            pinned_bytes=pinned.bytes,
            pinned_count=pinned.files,
            cache_limit_bytes=components.cache_max_bytes,
            thumbs_bytes=_photo_details(request).thumbnail_bytes(),
        )
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/assets/{asset_id}/preview", response_model=None)
async def asset_preview(asset_id: str, request: Request) -> FileResponse | JSONResponse:
    try:
        dependencies = _asset_dependencies(request)
        asset_file = await dependencies.files.preview_file(asset_id)
        return await _file_response(request, asset_file.blob_ref, media_type=_blob_media_type(asset_file.blob_ref))
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.delete("/assets/{asset_id}", response_model=AssetResponse)
async def delete_asset(asset_id: str, request: Request) -> AssetResponse | JSONResponse:
    try:
        asset = await _asset_dependencies(request).files.delete_asset(asset_id)
        return _asset_response(asset)
    except DomainError as exc:
        return _domain_error_response(request, exc)


THUMBNAIL_SIZES = (256, 512, 1024)
DEFAULT_THUMBNAIL_SIZE = 256


_pin_downloads: set[Any] = set()


def _start_pinned_download(request: Request, blob_ref: BlobRef) -> None:
    """Fetch the original into the cache in the background, then pin it (202 semantics)."""
    import asyncio

    components = storage_pipeline(request)

    async def download() -> None:
        try:
            await components.content.blob_path(blob_ref)
            await components.cache.set_pinned(blob_ref.id, True)
        except Exception:  # noqa: BLE001 - the next PUT retries; nothing to report to a finished request
            return

    task = asyncio.get_running_loop().create_task(download())
    _pin_downloads.add(task)
    task.add_done_callback(_pin_downloads.discard)


async def _save_upload_file(upload: UploadFile, upload_dir: Path) -> Path:
    upload_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(prefix="upload-", suffix=".tmp", dir=upload_dir, delete=False) as handle:
        temp_path = Path(handle.name)
        while chunk := await upload.read(1024 * 1024):
            handle.write(chunk)
    return temp_path


async def _file_response(
    request: Request,
    blob_ref: BlobRef,
    *,
    media_type: str,
    filename: str | None = None,
) -> FileResponse:
    """Serve a blob from a local copy; remote-only blobs are downloaded into the cache first."""
    path = await storage_pipeline(request).content.blob_path(blob_ref)
    resolved_media_type = (
        _sniff_image_media_type(path, fallback=media_type)
        if blob_ref.kind in {BlobKind.THUMBNAIL, BlobKind.PREVIEW}
        else media_type
    )
    response = FileResponse(path, media_type=resolved_media_type, filename=filename)
    response.headers.update(FILE_HARDENING_HEADERS)
    response.headers["Cache-Control"] = (
        "private, max-age=3600" if blob_ref.kind in {BlobKind.THUMBNAIL, BlobKind.PREVIEW} else "no-store"
    )
    return response


def _optional_form_value(value: object) -> str | None:
    if value is None:
        return None
    text = str(value).strip()
    return text or None


def _optional_epoch_ms(value: object) -> datetime | None:
    text = _optional_form_value(value)
    if text is None:
        return None
    try:
        milliseconds = int(text)
        moment = datetime.fromtimestamp(milliseconds / 1000, tz=UTC)
    except (ValueError, OverflowError, OSError) as exc:
        raise ValidationFailedError("Invalid file_mtime_ms", {"file_mtime_ms": text}) from exc
    if milliseconds <= 0:
        raise ValidationFailedError("Invalid file_mtime_ms", {"file_mtime_ms": text})
    return moment


_UPLOAD_SOURCE_KINDS = {
    AssetSourceKind.UPLOAD.value: AssetSourceKind.UPLOAD,
    AssetSourceKind.SHARE.value: AssetSourceKind.SHARE,
}


def _upload_source(request: Request, value: object) -> AssetSource | None:
    """ "Añadido desde <este dispositivo>" for a manual upload or share; None before a vault exists (no device id).
    `asset_id` is filled by the ingestion service once the asset exists."""
    text = _optional_form_value(value) or AssetSourceKind.UPLOAD.value
    kind = _UPLOAD_SOURCE_KINDS.get(text)
    if kind is None:
        raise ValidationFailedError(
            "Invalid source_kind", {"source_kind": text, "allowed": sorted(_UPLOAD_SOURCE_KINDS)}
        )
    device_id = _photo_details(request).current_device_id()
    if device_id is None:
        return None
    return AssetSource(
        asset_id="", device_id=device_id, kind=kind, label=None, bucket_kind=None, added_at=datetime.now(UTC)
    )


def _optional_asset_mode(value: object) -> AssetMode | None:
    text = _optional_form_value(value)
    if text is None:
        return None
    try:
        return AssetMode(text)
    except ValueError as exc:
        raise ValidationFailedError("Invalid asset mode", {"mode": text}) from exc


def _sniff_image_media_type(path: Path, *, fallback: str = "image/jpeg") -> str:
    try:
        with path.open("rb") as handle:
            head = handle.read(12)
    except OSError:
        return fallback
    if len(head) >= 12 and head[:4] == b"RIFF" and head[8:12] == b"WEBP":
        return "image/webp"
    if head.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if head.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    return fallback


def _blob_media_type(blob_ref: BlobRef) -> str:
    if blob_ref.object_key.lower().endswith(".webp"):
        return "image/webp"
    if blob_ref.kind.value in {"thumbnail", "preview"}:
        return "image/jpeg"
    if blob_ref.object_key.lower().endswith((".jpg", ".jpeg")):
        return "image/jpeg"
    if blob_ref.object_key.lower().endswith(".png"):
        return "image/png"
    return "application/octet-stream"
