"""Drive: listing, folders, and renaming or moving files."""

from __future__ import annotations

from typing import Any

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel, Field

from bento.application.drive import (
    CreateFolderCommand,
    ListDriveItemsQuery,
    MoveAssetCommand,
    MoveFolderCommand,
    RenameFolderCommand,
    UpdateAssetCommand,
)
from bento.application.drive_quick_access import QUICK_ACCESS_DEFAULT_LIMIT
from bento.domain.drive import DriveItem, DriveSort, Folder, SortOrder
from bento.domain.errors import DomainError, ValidationFailedError
from bento.domain.spaces import resolve_space
from bento.interfaces.http.routes_common import (
    AssetResponse,
    FolderResponse,
    _apply_grid_details,
    _asset_response,
    _check_parent_space,
    _domain_error_response,
    _folder_response,
    _product_dependencies,
    _safe_limit,
)

router = APIRouter()


class DriveItemResponse(BaseModel):
    type: str
    id: str
    name: str
    updated_at: str
    asset: AssetResponse | None = None
    folder: FolderResponse | None = None
    item_count: int | None = None
    """Folders only: live direct children (subfolders and files)."""


class DriveBreadcrumbResponse(BaseModel):
    folder_id: str | None
    name: str


class DriveItemsResponse(BaseModel):
    breadcrumbs: list[DriveBreadcrumbResponse] = Field(default_factory=list)
    items: list[DriveItemResponse]
    next_cursor: str | None


class FolderCreateRequest(BaseModel):
    name: str
    parent_id: str | None = None
    space_id: str | None = Field(default=None, max_length=64)
    """Defaults to the parent's space (or `personal`); a different one is `space_mismatch`."""


class FolderPatchRequest(BaseModel):
    name: str | None = None
    parent_id: str | None = None


class FolderPinRequest(BaseModel):
    position: float | None = Field(default=None, allow_inf_nan=False)
    """Without it the folder goes after the last pinned one (an already pinned folder keeps its place)."""


class QuickAccessFolderResponse(BaseModel):
    folder: FolderResponse
    item_count: int


class QuickAccessResponse(BaseModel):
    pinned: list[QuickAccessFolderResponse]
    recent: list[AssetResponse]
    starred: list[AssetResponse]


class AssetPatchRequest(BaseModel):
    name: str


class AssetMoveRequest(BaseModel):
    folder_id: str | None = None


@router.get("/drive/items", response_model=DriveItemsResponse)
async def drive_items(
    request: Request,
    folder_id: str | None = None,
    cursor: str | None = None,
    limit: int = 50,
    sort: DriveSort | None = None,
    order: SortOrder | None = None,
    space: str | None = None,
) -> DriveItemsResponse | JSONResponse:
    """`sort` (`name|modified|size|kind`) puts folders first; without it the listing is newest first, mixed.
    `order` defaults to `asc` (`desc` for `modified`). Keep the same `sort`/`order` across a cursor's pages."""
    try:
        resolve_space(space)
        dependencies = _product_dependencies(request)
        result = await dependencies.drive.list_items(
            ListDriveItemsQuery(folder_id=folder_id, cursor=cursor, limit=_safe_limit(limit), sort=sort, order=order)
        )
        items = [_drive_item_response(item) for item in result.items]
        # Remote state, thumbnail etag and local states for the page's files: batched queries, not per item.
        _apply_grid_details(request, [item.asset for item in items if item.asset is not None])
        return DriveItemsResponse(
            breadcrumbs=await _drive_breadcrumbs(dependencies.folders, folder_id),
            items=items,
            next_cursor=result.next_cursor,
        )
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/drive/folders", response_model=FolderResponse)
async def create_folder(request: Request, body: FolderCreateRequest) -> FolderResponse | JSONResponse:
    try:
        dependencies = _product_dependencies(request)
        space_id = resolve_space(body.space_id)
        if body.space_id is not None:
            await _check_parent_space(dependencies, space_id, folder_id=body.parent_id)
        folder = await dependencies.drive.create_folder(CreateFolderCommand(name=body.name, parent_id=body.parent_id))
        return _folder_response(folder)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.patch("/drive/folders/{folder_id}", response_model=FolderResponse)
async def update_folder(folder_id: str, request: Request, body: FolderPatchRequest) -> FolderResponse | JSONResponse:
    try:
        drive = _product_dependencies(request).drive
        folder: Folder | None = None
        if "name" in body.model_fields_set and body.name is not None:
            folder = await drive.rename_folder(RenameFolderCommand(folder_id=folder_id, name=body.name))
        if "parent_id" in body.model_fields_set:
            folder = await drive.move_folder(MoveFolderCommand(folder_id=folder_id, parent_id=body.parent_id))
        if folder is None:
            raise ValidationFailedError("Folder update requires name or parent_id")
        return _folder_response(folder)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.delete("/drive/folders/{folder_id}", response_model=FolderResponse)
async def delete_folder(folder_id: str, request: Request) -> FolderResponse | JSONResponse:
    try:
        folder = await _product_dependencies(request).drive.delete_folder(folder_id)
        return _folder_response(folder)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.put("/drive/folders/{folder_id}/pin", response_model=FolderResponse)
async def pin_folder(
    folder_id: str, request: Request, body: FolderPinRequest | None = None
) -> FolderResponse | JSONResponse:
    """Pins a live folder at `position` (fractional: the client sends the midpoint between neighbours to reorder).
    The pin belongs to the folder, so it acts in the folder's space."""
    try:
        folder = await _product_dependencies(request).quick_access.pin(
            folder_id, body.position if body is not None else None
        )
        return _folder_response(folder)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.delete("/drive/folders/{folder_id}/pin", response_model=FolderResponse)
async def unpin_folder(folder_id: str, request: Request) -> FolderResponse | JSONResponse:
    try:
        return _folder_response(await _product_dependencies(request).quick_access.unpin(folder_id))
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.get("/drive/quick-access", response_model=QuickAccessResponse)
async def drive_quick_access(
    request: Request,
    recent_limit: int = QUICK_ACCESS_DEFAULT_LIMIT,
    starred_limit: int = QUICK_ACCESS_DEFAULT_LIMIT,
    space: str | None = None,
) -> QuickAccessResponse | JSONResponse:
    """Live pinned folders by `pin_position` with child counts; live `mode=drive` assets by `updated_at` desc
    (`starred`: favorites only), with `remote_state` and local states like `/drive/items`. Limits: 1..50.
    `space` scopes it like `/drive/items` (only `personal` while shared spaces are not mounted)."""
    try:
        resolve_space(space)
        result = await _product_dependencies(request).quick_access.quick_access(
            recent_limit=recent_limit, starred_limit=starred_limit
        )
        return QuickAccessResponse(
            pinned=[
                QuickAccessFolderResponse(folder=_folder_response(item.folder), item_count=item.item_count)
                for item in result.pinned
            ],
            recent=_apply_grid_details(request, [_asset_response(asset) for asset in result.recent]),
            starred=_apply_grid_details(request, [_asset_response(asset) for asset in result.starred]),
        )
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.patch("/drive/items/{asset_id}", response_model=AssetResponse)
async def rename_drive_asset(asset_id: str, request: Request, body: AssetPatchRequest) -> AssetResponse | JSONResponse:
    try:
        asset = await _product_dependencies(request).drive.rename_asset(
            UpdateAssetCommand(asset_id=asset_id, filename=body.name)
        )
        return _asset_response(asset)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/drive/items/{asset_id}/move", response_model=AssetResponse)
async def move_drive_asset(asset_id: str, request: Request, body: AssetMoveRequest) -> AssetResponse | JSONResponse:
    try:
        asset = await _product_dependencies(request).drive.move_asset(
            MoveAssetCommand(asset_id=asset_id, folder_id=body.folder_id)
        )
        return _asset_response(asset)
    except DomainError as exc:
        return _domain_error_response(request, exc)


def _drive_item_response(item: DriveItem) -> DriveItemResponse:
    return DriveItemResponse(
        type=item.type.value,
        id=item.id,
        name=item.name,
        updated_at=item.updated_at.isoformat(),
        asset=_asset_response(item.asset) if item.asset is not None else None,
        folder=_folder_response(item.folder) if item.folder is not None else None,
        item_count=item.item_count,
    )


async def _drive_breadcrumbs(folders: Any, folder_id: str | None) -> list[DriveBreadcrumbResponse]:
    breadcrumbs: list[DriveBreadcrumbResponse] = []
    seen: set[str] = set()
    current_id = folder_id
    while current_id is not None and current_id not in seen:
        seen.add(current_id)
        folder = await folders.get(current_id)
        if folder is None:
            break
        breadcrumbs.append(DriveBreadcrumbResponse(folder_id=folder.id, name=folder.name))
        current_id = folder.parent_id
    breadcrumbs.reverse()
    return breadcrumbs
