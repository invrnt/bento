"""The `/api` router: every HTTP route module, included in a fixed order (the OpenAPI export depends on it)."""

from __future__ import annotations

from fastapi import APIRouter

from bento.interfaces.http.routes_account import router as account_router
from bento.interfaces.http.routes_activity import router as activity_router
from bento.interfaces.http.routes_addons import router as addons_router
from bento.interfaces.http.routes_android import router as android_router
from bento.interfaces.http.routes_assets import router as assets_router
from bento.interfaces.http.routes_backup import router as backup_router
from bento.interfaces.http.routes_content import router as content_router
from bento.interfaces.http.routes_dev import router as dev_router
from bento.interfaces.http.routes_devices import router as devices_router
from bento.interfaces.http.routes_drive import router as drive_router
from bento.interfaces.http.routes_drive_paths import router as drive_paths_router
from bento.interfaces.http.routes_events import router as events_router
from bento.interfaces.http.routes_jobs import router as jobs_router
from bento.interfaces.http.routes_pairing import router as pairing_router
from bento.interfaces.http.routes_photos import router as photos_router
from bento.interfaces.http.routes_search import router as search_router
from bento.interfaces.http.routes_settings import router as settings_router
from bento.interfaces.http.routes_smart_search import router as smart_search_router
from bento.interfaces.http.routes_sync import router as sync_router
from bento.interfaces.http.routes_system import StorageMaintenanceDependencies
from bento.interfaces.http.routes_system import router as system_router
from bento.interfaces.http.routes_telegram import router as telegram_router
from bento.interfaces.http.routes_trash import router as trash_router
from bento.interfaces.http.routes_vault import router as vault_router

__all__ = ["StorageMaintenanceDependencies", "router"]

router = APIRouter()
router.include_router(search_router)
router.include_router(settings_router)
router.include_router(dev_router)
router.include_router(account_router)
router.include_router(vault_router)
router.include_router(telegram_router)
router.include_router(pairing_router)
router.include_router(devices_router)
router.include_router(content_router)
router.include_router(backup_router)
router.include_router(trash_router)
router.include_router(activity_router)
router.include_router(sync_router)
router.include_router(drive_paths_router)
router.include_router(android_router)
router.include_router(events_router)
router.include_router(smart_search_router)
router.include_router(addons_router)
router.include_router(system_router)
router.include_router(drive_router)
router.include_router(photos_router)
router.include_router(jobs_router)
router.include_router(assets_router)
