"""Optional runtime addon endpoints (`/api/addons`): status, 1-click install, and remove."""

from __future__ import annotations

from pathlib import Path
from typing import Any

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel

from bento.adapters.runtime.addon_manager import VALID_ADDONS, RuntimeAddonManager

router = APIRouter()


class AddonStatusResponse(BaseModel):
    id: str
    installed: bool
    state: str
    source: str
    bytes_done: int
    bytes_total: int
    error: str | None = None


class AddonListResponse(BaseModel):
    items: list[AddonStatusResponse]


def addon_manager(request: Request) -> RuntimeAddonManager:
    cached = getattr(request.app.state, "addon_manager", None)
    if cached is not None:
        return cached
    settings = request.app.state.settings
    manager = RuntimeAddonManager(
        Path(str(settings.data_dir)),
        app_version=str(getattr(settings, "app_version", "0.1.0")),
    )
    request.app.state.addon_manager = manager
    return manager


@router.get("/addons", response_model=AddonListResponse)
async def list_addons(request: Request) -> AddonListResponse:
    items = [AddonStatusResponse(**item.as_dict()) for item in addon_manager(request).list_statuses()]
    return AddonListResponse(items=items)


@router.post("/addons/{addon_id}/install", response_model=AddonStatusResponse)
async def install_addon(addon_id: str, request: Request) -> Any:
    if addon_id not in VALID_ADDONS:
        return JSONResponse(
            status_code=404, content={"error": {"code": "addon_not_found", "message": f"Unknown addon: {addon_id}"}}
        )
    status = addon_manager(request).start_install(addon_id)
    return AddonStatusResponse(**status.as_dict())


@router.delete("/addons/{addon_id}", response_model=AddonStatusResponse)
async def remove_addon(addon_id: str, request: Request) -> Any:
    if addon_id not in VALID_ADDONS:
        return JSONResponse(
            status_code=404, content={"error": {"code": "addon_not_found", "message": f"Unknown addon: {addon_id}"}}
        )
    status = addon_manager(request).remove(addon_id)
    return AddonStatusResponse(**status.as_dict())
