"""Health, version, the settings summary and storage reclaim."""

from __future__ import annotations

import logging
from dataclasses import dataclass
from typing import Any

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel

from bento.application.settings import resolve_model_path
from bento.application.storage_maintenance import StorageMaintenanceService
from bento.domain.errors import DomainError
from bento.infrastructure.settings import Settings
from bento.interfaces.http.routes_common import _data_dir, _domain_error_response, _settings
from bento.interfaces.http.routes_content import pipeline as storage_pipeline
from bento.interfaces.http.routes_smart_search import activation_service as smart_search_activation
from bento.interfaces.http.routes_smart_search import live_embeddings_provider

LOGGER = logging.getLogger("bento.http")

router = APIRouter()


class HealthResponse(BaseModel):
    status: str
    storage_backend: str
    telegram_configured: bool


class VersionResponse(BaseModel):
    name: str
    version: str
    environment: str


class StorageMaintenanceStatusResponse(BaseModel):
    connection_state: str
    can_reclaim: bool
    fully_remote: bool
    reclaimable_bytes: int
    reclaimable_files: int
    local_blob_count: int
    telegram_blob_count: int


class SettingsResponse(BaseModel):
    storage_backend: str
    worker_concurrency: int
    telegram_configured: bool
    telegram_enabled: bool
    ocr_enabled: bool
    ocr_state: str
    embeddings_enabled: bool
    embeddings_state: str
    model_available: bool
    worker_status: str
    data_paths: dict[str, str]
    storage_maintenance: StorageMaintenanceStatusResponse


class StorageReclaimResponse(BaseModel):
    freed_bytes: int
    deleted_files: int
    retained_bytes: int
    retained_files: int
    skipped_recent_files: int


@dataclass(frozen=True, slots=True)
class StorageMaintenanceDependencies:
    service: StorageMaintenanceService


@router.get("/health", response_model=HealthResponse)
async def health(request: Request) -> dict[str, Any]:
    settings = _settings(request)
    return {
        "status": "ok",
        "storage_backend": settings.storage_backend,
        "telegram_configured": settings.telegram_configured,
    }


@router.get("/version", response_model=VersionResponse)
async def version(request: Request) -> dict[str, str]:
    settings = _settings(request)
    return {
        "name": settings.app_name,
        "version": settings.app_version,
        "environment": settings.environment,
    }


@router.get("/settings", response_model=SettingsResponse)
async def public_settings(request: Request) -> dict[str, Any]:
    settings = _settings(request)
    data_dir = _data_dir(settings)
    ocr_enabled = settings.ocr_provider != "disabled"
    embeddings_provider = live_embeddings_provider(request)
    embeddings_enabled = embeddings_provider != "disabled"
    embeddings_state, model_available = await _embeddings_status(request, settings, embeddings_provider)
    maintenance = await _storage_maintenance_dependencies(request).service.status()
    return {
        "storage_backend": settings.storage_backend,
        "worker_concurrency": settings.worker_concurrency,
        "telegram_configured": settings.telegram_configured,
        "telegram_enabled": settings.storage_backend == "telegram" and settings.telegram_configured,
        "ocr_enabled": ocr_enabled,
        "ocr_state": "ready" if ocr_enabled else "disabled",
        "embeddings_enabled": embeddings_enabled,
        "embeddings_state": embeddings_state,
        "model_available": model_available,
        "worker_status": "running" if settings.worker_concurrency > 0 else "stopped",
        "data_paths": {
            "cache": str(data_dir / "cache"),
            "config": str(data_dir / "config"),
            "db": str(data_dir / "db"),
            "journal": str(data_dir / "journal"),
            "models": str(data_dir / "models"),
            "uploads": str(data_dir / "uploads"),
        },
        "storage_maintenance": _storage_maintenance_status_response(maintenance),
    }


@router.post("/admin/storage/reclaim", response_model=StorageReclaimResponse)
async def reclaim_storage(request: Request) -> StorageReclaimResponse | JSONResponse:
    try:
        result = await _storage_maintenance_dependencies(request).service.reclaim()
        return StorageReclaimResponse(
            freed_bytes=result.freed_bytes,
            deleted_files=result.deleted_files,
            retained_bytes=result.retained_bytes,
            retained_files=result.retained_files,
            skipped_recent_files=result.skipped_recent_files,
        )
    except DomainError as exc:
        return _domain_error_response(request, exc)


def _storage_maintenance_dependencies(request: Request) -> StorageMaintenanceDependencies:
    cached = getattr(request.app.state, "storage_maintenance_dependencies", None)
    if cached is not None:
        return cached
    dependencies = StorageMaintenanceDependencies(service=storage_pipeline(request).maintenance)
    request.app.state.storage_maintenance_dependencies = dependencies
    return dependencies


async def _embeddings_status(request: Request, settings: Settings, provider: str) -> tuple[str, bool]:
    """`(embeddings_state, model_available)` for old clients (`api/smart-search-contract.md`), for `provider` as in
    effect now.

    `managed` folds the smart search status (`legacy_embeddings_state()`) and its verified install; `custom`
    looks for the person's own model file (`custom_model_path`)."""
    if provider == "managed":
        try:
            view = await smart_search_activation(request).status()
        except Exception as exc:  # noqa: BLE001 - the settings summary never fails on smart search bookkeeping
            LOGGER.warning("Could not read the smart search status: %s", exc.__class__.__name__)
            return "pending", False
        return view.status.legacy_embeddings_state().value, view.model_installed
    model_path = str(settings.custom_model_path or "").strip()
    model_available = bool(model_path) and resolve_model_path(model_path, settings.data_dir).is_file()
    if provider == "disabled":
        return "disabled", model_available
    if provider == "mock":
        return "ready", model_available
    return ("ready" if model_available else "pending"), model_available


def _storage_maintenance_status_response(status: Any) -> StorageMaintenanceStatusResponse:
    return StorageMaintenanceStatusResponse(
        connection_state=status.connection_state,
        can_reclaim=status.can_reclaim,
        fully_remote=status.fully_remote,
        reclaimable_bytes=status.reclaimable_bytes,
        reclaimable_files=status.reclaimable_files,
        local_blob_count=status.local_blob_count,
        telegram_blob_count=status.telegram_blob_count,
    )
