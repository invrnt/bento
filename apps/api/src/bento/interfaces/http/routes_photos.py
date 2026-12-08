"""Photos: timeline, selections and bulk actions, memories, albums and per-photo edits."""

from __future__ import annotations

from datetime import date
from typing import Literal

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel, Field

from bento.application.photos import (
    AddAlbumAssetCommand,
    BulkAction,
    CreateAlbumCommand,
    EditPhotoDateCommand,
    PhotoBulkCommand,
    SelectPhotosCommand,
    TimelineQuery,
    UpdateAlbumCommand,
)
from bento.domain.assets import Asset
from bento.domain.errors import AssetNotFoundError, DomainError
from bento.domain.photos import Album, MemoryDay, TimelineFilterSpec, TimelineGroup
from bento.domain.spaces import PERSONAL_SPACE_ID, resolve_space
from bento.interfaces.http.routes_common import (
    AssetResponse,
    AssetSourceResponse,
    _apply_grid_details,
    _apply_local_states,
    _asset_dependencies,
    _asset_response,
    _domain_error_response,
    _photo_details,
    _product_dependencies,
    _safe_limit,
)

router = APIRouter()


class PhotoTimelineGroupResponse(BaseModel):
    date: str
    assets: list[AssetResponse]


class PhotoTimelineResponse(BaseModel):
    groups: list[PhotoTimelineGroupResponse]
    next_cursor: str | None


class PhotoTimelineMonthResponse(BaseModel):
    month: str
    count: int
    first_cursor: str


class PhotoTimelineIndexResponse(BaseModel):
    months: list[PhotoTimelineMonthResponse]


class PhotoSelectionRequest(BaseModel):
    filter: str = "all"
    from_local: str | None = Field(default=None, max_length=26)
    """Newest bound, inclusive: a `taken_local` value or a `YYYY-MM`/`YYYY-MM-DD` prefix (the whole prefix)."""
    to_local: str | None = Field(default=None, max_length=26)
    """Oldest bound, exclusive: a `taken_local` value or a prefix (the whole prefix and everything older)."""
    asset_ids: list[str] = Field(default_factory=list, max_length=100_000)


class PhotoSelectionResponse(BaseModel):
    selection_id: str
    count: int


class PhotoBulkRequest(BaseModel):
    selection_id: str | None = None
    asset_ids: list[str] = Field(default_factory=list, max_length=100_000)
    action: Literal["favorite", "unfavorite", "trash", "add_to_album", "move", "shift_date", "set_date"]
    album_id: str | None = None
    folder_id: str | None = None
    delta_minutes: int | None = None
    taken_local: str | None = Field(default=None, max_length=26)
    offset_min: int | None = None


class PhotoBulkResponse(BaseModel):
    count: int


class PhotoDateRequest(BaseModel):
    taken_local: str = Field(max_length=26)
    offset_min: int | None = None


class PhotoRotateRequest(BaseModel):
    degrees: Literal[90, -90, 180]


class PhotoMemoryResponse(BaseModel):
    years_ago: int
    day: str
    count: int
    cover_asset_id: str
    cursor: str


class PhotoMemoriesResponse(BaseModel):
    items: list[PhotoMemoryResponse]


class FavoriteRequest(BaseModel):
    favorite: bool


class AlbumResponse(BaseModel):
    id: str
    space_id: str = PERSONAL_SPACE_ID
    title: str
    asset_ids: list[str]
    created_at: str
    updated_at: str
    deleted_at: str | None = None
    cover_asset_id: str | None = None
    """Chosen on this device (not synced to other devices); `null` lets the client pick one."""


class AlbumCreateRequest(BaseModel):
    title: str
    space_id: str | None = Field(default=None, max_length=64)


class AlbumPatchRequest(BaseModel):
    title: str | None = Field(default=None, max_length=255)
    cover_asset_id: str | None = Field(default=None, max_length=64)


class AlbumItemRequest(BaseModel):
    asset_id: str


class AlbumsResponse(BaseModel):
    items: list[AlbumResponse]
    next_cursor: str | None


@router.get("/photos/timeline", response_model=PhotoTimelineResponse)
async def photos_timeline(
    request: Request,
    cursor: str | None = None,
    limit: int = 50,
    filter: str | None = None,
    space: str | None = None,
) -> PhotoTimelineResponse | JSONResponse:
    """Newest first by local capture time, grouped by local day. `filter`: `all` (default), `favorites`, `videos`,
    `screenshots`, `motion`, `album:<id>`, `device:<id>`. Keep the same `filter` across a cursor's pages; adjacent
    groups of consecutive pages may share a day."""
    try:
        resolve_space(space)
        dependencies = _product_dependencies(request)
        result = await dependencies.photos.timeline(
            TimelineQuery(cursor=cursor, limit=_safe_limit(limit), filter=TimelineFilterSpec.parse(filter))
        )
        found = await dependencies.assets.get_many(
            [asset_id for group in result.groups for asset_id in group.asset_ids]
        )
        groups = [_timeline_group_response(found, group) for group in result.groups]
        _apply_grid_details(request, [asset for group in groups for asset in group.assets])
        return PhotoTimelineResponse(groups=groups, next_cursor=result.next_cursor)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/photos/timeline/index", response_model=PhotoTimelineIndexResponse)
async def photos_timeline_index(
    request: Request, filter: str | None = None, space: str | None = None
) -> PhotoTimelineIndexResponse | JSONResponse:
    """Local months with counts and a cursor to jump to each (fast scroller), for the same `filter` values as the
    timeline: one grouped query."""
    try:
        resolve_space(space)
        months = await _product_dependencies(request).photos.month_index(TimelineFilterSpec.parse(filter))
        return PhotoTimelineIndexResponse(
            months=[
                PhotoTimelineMonthResponse(month=month.month, count=month.count, first_cursor=month.first_cursor)
                for month in months
            ]
        )
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/photos/selection", response_model=PhotoSelectionResponse)
async def create_photo_selection(
    request: Request, body: PhotoSelectionRequest
) -> PhotoSelectionResponse | JSONResponse:
    """A server-side selection over items the client never loaded (select a day, a month, everything), usable by
    `POST /photos/bulk` for 10 minutes. Without bounds and `asset_ids` it selects the whole `filter`."""
    try:
        selection = await _product_dependencies(request).photos.create_selection(
            SelectPhotosCommand(
                filter=TimelineFilterSpec.parse(body.filter),
                from_local=body.from_local,
                to_local=body.to_local,
                asset_ids=tuple(body.asset_ids),
            )
        )
        return PhotoSelectionResponse(selection_id=selection.id, count=selection.count)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/photos/bulk", response_model=PhotoBulkResponse)
async def bulk_photo_action(request: Request, body: PhotoBulkRequest) -> PhotoBulkResponse | JSONResponse:
    """Applies `action` to the selection and/or `asset_ids`; `count` is how many assets it changed."""
    try:
        count = await _product_dependencies(request).photos.bulk(
            PhotoBulkCommand(
                action=BulkAction(body.action),
                selection_id=body.selection_id,
                asset_ids=tuple(body.asset_ids),
                album_id=body.album_id,
                folder_id=body.folder_id,
                delta_minutes=body.delta_minutes,
                taken_local=body.taken_local,
                offset_min=body.offset_min,
            )
        )
        return PhotoBulkResponse(count=count)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/photos/memories", response_model=PhotoMemoriesResponse)
async def photo_memories(
    request: Request, today: date, space: str | None = None
) -> PhotoMemoriesResponse | JSONResponse:
    """ "Hace N años": days of earlier years with the same local day as `today` (the viewer's date), one per year,
    at least 3 items, newest year first, at most 10."""
    try:
        resolve_space(space)
        days = await _product_dependencies(request).photos.memories(today)
        return PhotoMemoriesResponse(items=[_memory_response(day) for day in days])
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/photos/albums", response_model=AlbumsResponse)
async def list_albums(
    request: Request,
    cursor: str | None = None,
    limit: int = 50,
    space: str | None = None,
) -> AlbumsResponse | JSONResponse:
    try:
        resolve_space(space)
        albums, next_cursor = await _product_dependencies(request).photos.list_albums(
            cursor=cursor,
            limit=_safe_limit(limit),
        )
        return AlbumsResponse(items=[_album_response(album) for album in albums], next_cursor=next_cursor)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/photos/albums", response_model=AlbumResponse)
async def create_album(request: Request, body: AlbumCreateRequest) -> AlbumResponse | JSONResponse:
    try:
        resolve_space(body.space_id)
        album = await _product_dependencies(request).photos.create_album(CreateAlbumCommand(title=body.title))
        return _album_response(album)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/photos/albums/{album_id}", response_model=AlbumResponse)
async def album_detail(album_id: str, request: Request) -> AlbumResponse | JSONResponse:
    try:
        return _album_response(await _product_dependencies(request).photos.get_album(album_id))
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.patch("/photos/albums/{album_id}", response_model=AlbumResponse)
async def update_album(album_id: str, request: Request, body: AlbumPatchRequest) -> AlbumResponse | JSONResponse:
    """`title` renames (synced); `cover_asset_id` picks the cover among the album's photos, `null` clears it."""
    try:
        album = await _product_dependencies(request).photos.update_album(
            UpdateAlbumCommand(
                album_id=album_id,
                title=body.title if "title" in body.model_fields_set else None,
                cover_asset_id=body.cover_asset_id,
                set_cover="cover_asset_id" in body.model_fields_set,
            )
        )
        return _album_response(album)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.delete("/photos/albums/{album_id}", response_model=AlbumResponse)
async def delete_album(album_id: str, request: Request) -> AlbumResponse | JSONResponse:
    """Deletes the album on every device; its photos stay in the library."""
    try:
        return _album_response(await _product_dependencies(request).photos.delete_album(album_id))
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.delete("/photos/albums/{album_id}/items/{asset_id}", response_model=AlbumResponse)
async def remove_album_item(album_id: str, asset_id: str, request: Request) -> AlbumResponse | JSONResponse:
    try:
        album = await _product_dependencies(request).photos.remove_asset_from_album(
            AddAlbumAssetCommand(album_id=album_id, asset_id=asset_id)
        )
        return _album_response(album)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/photos/albums/{album_id}/items", response_model=AlbumResponse)
async def add_album_item(album_id: str, request: Request, body: AlbumItemRequest) -> AlbumResponse | JSONResponse:
    try:
        album = await _product_dependencies(request).photos.add_asset_to_album(
            AddAlbumAssetCommand(album_id=album_id, asset_id=body.asset_id)
        )
        return _album_response(album)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/photos/{asset_id}", response_model=AssetResponse)
async def photo_detail(asset_id: str, request: Request) -> AssetResponse | JSONResponse:
    """The asset with its `sources` ("Añadido desde") and `previous_version_id` (D4)."""
    try:
        asset = await _asset_dependencies(request).files.get_asset(asset_id)
        response = _apply_grid_details(request, [_asset_response(asset)])[0]
        details = _photo_details(request)
        response.sources = [
            AssetSourceResponse(
                device_id=source.device_id,
                device_name=source.device_name,
                kind=source.kind,
                label=source.label,
                added_at=source.added_at.isoformat(),
            )
            for source in details.sources(asset_id)
        ]
        response.previous_version_id = details.previous_version_id(asset_id)
        return response
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.patch("/photos/{asset_id}/date", response_model=AssetResponse)
async def edit_photo_date(asset_id: str, request: Request, body: PhotoDateRequest) -> AssetResponse | JSONResponse:
    """ "Editar fecha y hora": sets the capture time (`taken_local` wall time + `offset_min`); the original file is
    never rewritten. An automatically placed photo moves to its new month folder."""
    try:
        asset = await _product_dependencies(request).photos.edit_date(
            EditPhotoDateCommand(asset_id=asset_id, taken_local=body.taken_local, offset_min=body.offset_min)
        )
        return _apply_local_states(request, [_asset_response(asset)])[0]
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/photos/{asset_id}/rotate", response_model=AssetResponse)
async def rotate_photo(asset_id: str, request: Request, body: PhotoRotateRequest) -> AssetResponse | JSONResponse:
    """Display-only rotation override (synced, no re-encode); accumulates modulo 360."""
    try:
        asset = await _product_dependencies(request).photos.rotate(asset_id, body.degrees)
        return _apply_local_states(request, [_asset_response(asset)])[0]
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/photos/{asset_id}/favorite", response_model=AssetResponse)
async def set_photo_favorite(asset_id: str, request: Request, body: FavoriteRequest) -> AssetResponse | JSONResponse:
    try:
        dependencies = _product_dependencies(request)
        asset = await dependencies.assets.get(asset_id)
        if asset is None:
            raise AssetNotFoundError(asset_id)
        if asset.favorite != body.favorite:
            asset = await dependencies.photos.toggle_favorite(asset_id)
        return _apply_local_states(request, [_asset_response(asset)])[0]
    except DomainError as exc:
        return _domain_error_response(request, exc)


def _timeline_group_response(found: dict[str, Asset], group: TimelineGroup) -> PhotoTimelineGroupResponse:
    return PhotoTimelineGroupResponse(
        date=group.day.isoformat(),
        assets=[_asset_response(found[asset_id]) for asset_id in group.asset_ids if asset_id in found],
    )


def _memory_response(day: MemoryDay) -> PhotoMemoryResponse:
    return PhotoMemoryResponse(
        years_ago=day.years_ago, day=day.day, count=day.count, cover_asset_id=day.cover_asset_id, cursor=day.cursor
    )


def _album_response(album: Album) -> AlbumResponse:
    return AlbumResponse(
        id=album.id,
        space_id=album.space_id,
        title=album.title,
        asset_ids=sorted(album.asset_ids),
        created_at=album.created_at.isoformat(),
        updated_at=album.updated_at.isoformat(),
        deleted_at=album.deleted_at.isoformat() if album.deleted_at else None,
        cover_asset_id=album.cover_asset_id,
    )
