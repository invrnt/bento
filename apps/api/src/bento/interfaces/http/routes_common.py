"""Shared pieces of the product routes (Drive, Photos, assets, jobs): the asset and folder response models, the
cached route dependencies, the asset response builders and the domain error mapping."""

from __future__ import annotations

import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from urllib.parse import quote

from fastapi import Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel, Field

from bento.application.drive import DriveUseCases
from bento.application.drive_quick_access import DriveQuickAccessUseCases
from bento.application.ingestion import AssetFileQueryService, AssetIngestionService
from bento.application.jobs import JobsUseCases
from bento.application.photo_placement import PhotoPlacementService
from bento.application.photo_selection import PhotoSelectionStore
from bento.application.photos import PhotosUseCases
from bento.domain.assets import Asset, AssetKind, MediaSubtype
from bento.domain.drive import Folder
from bento.domain.errors import DomainError, UnsupportedMediaTypeError
from bento.domain.exif import summarize_exif
from bento.domain.spaces import PERSONAL_SPACE_ID, SpaceMismatchError
from bento.infrastructure.settings import Settings
from bento.interfaces.http.routes_content import pipeline as storage_pipeline


class ExifSummaryResponse(BaseModel):
    camera_make: str | None = None
    camera_model: str | None = None
    lens_model: str | None = None
    exposure_time_s: float | None = None
    exposure_display: str | None = None
    f_number: float | None = None
    iso: int | None = None
    focal_length_mm: float | None = None
    latitude: float | None = None
    longitude: float | None = None


class AssetSourceResponse(BaseModel):
    device_id: str
    device_name: str | None = None
    kind: str
    label: str | None = None
    added_at: str


class AssetResponse(BaseModel):
    id: str
    space_id: str = PERSONAL_SPACE_ID
    kind: str
    mode: str
    folder_id: str | None
    filename: str
    mime_type: str
    size_bytes: int
    sha256: str
    favorite: bool
    processing_state: str
    created_at: str
    updated_at: str
    duplicate: bool = False
    preview_url: str | None = None
    taken_at: str | None = None
    thumbnail_url: str | None = None
    # `width`/`height` of the original (orientation applied), else of the largest stored thumbnail.
    width: int | None = None
    height: int | None = None
    duration_ms: int | None = None
    remote_state: str | None = None
    thumbnail_etag: str | None = None
    # Where the original is (`api/android-endpoints.md` §6): pinned for offline use, and openable offline.
    offline_pinned: bool = False
    locally_available: bool = False
    exif: ExifSummaryResponse | None = None
    """Parsed camera summary; absent when the file carries no usable EXIF."""
    taken_offset_min: int | None = None
    taken_local: str | None = None
    """Local wall time of the capture (`YYYY-MM-DDTHH:MM:SS.ffffff`): the timeline sort and grouping key."""
    taken_source: str | None = None
    date_estimated: bool = False
    """The capture time comes from the file name, the file date or the upload time."""
    media_subtype: str | None = None
    thumbhash: str | None = None
    rotation: int = 0
    placement: str = "auto"
    replaced_by: str | None = None
    motion: bool = False
    """A Motion Photo: `GET /assets/{id}/motion` streams its video."""
    sources: list[AssetSourceResponse] = Field(default_factory=list)
    """Detail only (`GET /photos/{id}`)."""
    previous_version_id: str | None = None
    """Detail only: the trashed asset this edited version replaced."""


class FolderResponse(BaseModel):
    id: str
    space_id: str = PERSONAL_SPACE_ID
    name: str
    parent_id: str | None
    created_at: str
    updated_at: str
    deleted_at: str | None = None
    pin_position: float | None = None
    """`null` = not pinned; pinned folders sort ascending. Per device (not synced yet)."""


@dataclass(frozen=True, slots=True)
class AssetRouteDependencies:
    ingestion: AssetIngestionService
    files: AssetFileQueryService
    blob_store: Any
    data_dir: Path
    resolver: Any


@dataclass(frozen=True, slots=True)
class ProductRouteDependencies:
    assets: Any
    drive: DriveUseCases
    folders: Any
    jobs: JobsUseCases
    jobs_queue: Any
    photos: PhotosUseCases
    quick_access: DriveQuickAccessUseCases


def _settings(request: Request) -> Settings:
    return request.app.state.settings


def _data_dir(settings: Settings) -> Path:
    return Path(settings.data_dir)


def _safe_limit(limit: int) -> int:
    return max(1, min(limit, 200))


async def _check_parent_space(
    dependencies: ProductRouteDependencies,
    space_id: str,
    *,
    folder_id: str | None = None,
    album_id: str | None = None,
) -> None:
    """A creating request names `space_id` and a parent: they must agree (contract § 3). A missing parent is left
    to the use case, which reports it with its own error."""
    if folder_id is not None:
        folder = await dependencies.folders.get(folder_id)
        if folder is not None and folder.space_id != space_id:
            raise SpaceMismatchError(space_id, folder.space_id)
    if album_id is not None:
        try:
            album = await dependencies.photos.get_album(album_id)
        except DomainError:
            return
        if album.space_id != space_id:
            raise SpaceMismatchError(space_id, album.space_id)


def _photo_details(request: Request) -> Any:
    from bento.adapters.repositories.photo_details import SQLitePhotoDetails

    return SQLitePhotoDetails(storage_pipeline(request).session_factory)


def _asset_dependencies(request: Request) -> AssetRouteDependencies:
    cached = getattr(request.app.state, "asset_route_dependencies", None)
    if cached is not None:
        return cached

    components = storage_pipeline(request)
    dependencies = AssetRouteDependencies(
        ingestion=components.ingestion,
        files=components.files,
        blob_store=components.local_store,
        data_dir=components.data_dir,
        resolver=components.local_resolver,
    )
    request.app.state.asset_route_dependencies = dependencies
    return dependencies


def _product_dependencies(request: Request) -> ProductRouteDependencies:
    cached = getattr(request.app.state, "product_route_dependencies", None)
    if cached is not None:
        return cached

    from bento.adapters.db.clock import SystemClock
    from bento.adapters.jobs import SQLiteJobQueue
    from bento.adapters.manifest import SQLiteManifestJournal
    from bento.adapters.repositories import SQLiteAlbumRepository, SQLiteAssetRepository, SQLiteFolderRepository
    from bento.infrastructure.db.engine import create_app_session_factory

    settings = _settings(request)
    data_dir = _data_dir(settings)
    clock = SystemClock()
    session_factory = create_app_session_factory(settings)
    assets = SQLiteAssetRepository(session_factory)
    folders = SQLiteFolderRepository(session_factory)
    albums = SQLiteAlbumRepository(session_factory)
    manifest = SQLiteManifestJournal(session_factory, clock, data_dir / "journal")
    jobs_queue = SQLiteJobQueue(session_factory, clock)
    drive = DriveUseCases(assets=assets, folders=folders, manifest=manifest, clock=clock)
    dependencies = ProductRouteDependencies(
        assets=assets,
        folders=folders,
        drive=drive,
        photos=PhotosUseCases(
            assets=assets,
            albums=albums,
            clock=clock,
            manifest=manifest,
            drive=drive,
            placement=PhotoPlacementService(folders=folders, assets=assets, manifest=manifest, clock=clock),
            selections=PhotoSelectionStore(clock=clock),
        ),
        jobs=JobsUseCases(jobs=jobs_queue, clock=clock),
        jobs_queue=jobs_queue,
        quick_access=DriveQuickAccessUseCases(folders=folders, assets=assets),
    )
    request.app.state.product_route_dependencies = dependencies
    return dependencies


def _asset_response(asset: Asset, *, duplicate: bool = False) -> AssetResponse:
    media_version = quote(asset.updated_at.isoformat(), safe="")
    has_media = asset.kind in {AssetKind.IMAGE, AssetKind.PDF, AssetKind.VIDEO}
    metadata = asset.metadata
    return AssetResponse(
        id=asset.id,
        space_id=asset.space_id,
        kind=asset.kind.value,
        mode=asset.mode.value,
        folder_id=asset.folder_id,
        filename=asset.filename,
        mime_type=metadata.mime_type,
        size_bytes=metadata.size_bytes,
        sha256=metadata.sha256,
        favorite=asset.favorite,
        processing_state=asset.processing_state.value,
        created_at=asset.created_at.isoformat(),
        updated_at=asset.updated_at.isoformat(),
        duplicate=duplicate,
        preview_url=f"/api/assets/{asset.id}/preview?v={media_version}" if has_media else None,
        taken_at=metadata.taken_at.isoformat() if metadata.taken_at else None,
        thumbnail_url=f"/api/assets/{asset.id}/thumbnail?size=256&v={media_version}" if has_media else None,
        width=metadata.width,
        height=metadata.height,
        duration_ms=metadata.duration_ms,
        exif=_exif_response(asset),
        taken_offset_min=metadata.taken_offset_min,
        taken_local=metadata.taken_local,
        taken_source=metadata.taken_source.value if metadata.taken_source is not None else None,
        date_estimated=metadata.taken_source.estimated if metadata.taken_source is not None else False,
        media_subtype=metadata.media_subtype.value if metadata.media_subtype is not None else None,
        thumbhash=metadata.thumbhash,
        rotation=asset.rotation,
        placement=asset.placement.value,
        replaced_by=asset.replaced_by,
        motion=metadata.media_subtype == MediaSubtype.MOTION_PHOTO and bool(metadata.motion_video_bytes),
    )


def _exif_response(asset: Asset) -> ExifSummaryResponse | None:
    summary = summarize_exif(asset.metadata.exif)
    if summary is None:
        return None
    return ExifSummaryResponse(**{name: getattr(summary, name) for name in ExifSummaryResponse.model_fields})


def _apply_grid_details(request: Request, responses: list[AssetResponse]) -> list[AssetResponse]:
    """Grid overlays for a page (`api/android-endpoints.md` §5): remote state, thumbnail etag, and the thumbnail's
    dimensions when the asset has none of its own; then the local states. Batched queries only."""
    details = _photo_details(request).details([response.id for response in responses])
    for response in responses:
        item = details.get(response.id)
        if item is None:
            continue
        if response.width is None or response.height is None:
            response.width, response.height = item.width, item.height
        response.remote_state, response.thumbnail_etag = item.remote_state, item.thumbnail_etag
        if response.thumbnail_url is not None and item.thumbnail_etag:
            response.thumbnail_url = f"/api/assets/{response.id}/thumbnail?size=256&etag={item.thumbnail_etag}"
    return _apply_local_states(request, responses)


def _apply_local_states(request: Request, responses: list[AssetResponse]) -> list[AssetResponse]:
    """Fills `offline_pinned`/`locally_available` for a page of assets with one batched lookup."""
    states = _photo_details(request).local_states([response.id for response in responses])
    for response in responses:
        state = states.get(response.id)
        if state is not None:
            response.offline_pinned, response.locally_available = state.offline_pinned, state.locally_available
    return responses


def _folder_response(folder: Folder) -> FolderResponse:
    return FolderResponse(
        id=folder.id,
        space_id=folder.space_id,
        name=folder.name,
        parent_id=folder.parent_id,
        created_at=folder.created_at.isoformat(),
        updated_at=folder.updated_at.isoformat(),
        deleted_at=folder.deleted_at.isoformat() if folder.deleted_at else None,
        pin_position=folder.pin_position,
    )


def _domain_error_response(request: Request, error: DomainError) -> JSONResponse:
    request_id = request.headers.get("x-request-id") or uuid.uuid4().hex
    return JSONResponse(
        status_code=_status_code(error),
        content={
            "error": {
                "code": error.code,
                "message": error.message,
                "details": error.details,
                "request_id": request_id,
            }
        },
    )


def _status_code(error: DomainError) -> int:
    if error.code in {
        "asset_not_found",
        "folder_not_found",
        "album_not_found",
        "job_not_found",
        "path_not_found",
        "selection_not_found",
        "space_not_found",
    }:
        return 404
    if error.code in {"duplicate_asset", "invalid_folder_move", "job_not_retryable", "path_ambiguous"}:
        return 409
    if error.code == "upload_too_large":
        return 413
    if isinstance(error, UnsupportedMediaTypeError):
        return 415
    if error.code in {"storage_unavailable", "telegram_not_configured"}:
        return 503
    return 400
