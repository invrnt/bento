"""The app database session factory, wired from settings (composition root)."""

from __future__ import annotations

from typing import TYPE_CHECKING

from bento.adapters.db.engine import create_session_factory, sqlite_url

if TYPE_CHECKING:
    from sqlalchemy.orm import Session, sessionmaker

    from bento.infrastructure.settings import Settings


def create_app_session_factory(settings: Settings) -> sessionmaker[Session]:
    """Session factory for the app database (`<data_dir>/db/bento.sqlite3`) used by API and worker composition.

    Sync change capture is installed explicitly whenever the storage backend can sync, so every writer of
    synced tables (drive, photos, devices, catalog) produces sync ops even without the process-wide hook.
    """
    from bento.adapters.sync.capture import install_change_capture
    from bento.infrastructure.settings import settings_database_path

    factory = create_session_factory(sqlite_url(settings_database_path(settings)))
    if settings.storage_backend != "local":
        install_change_capture(factory)
    return factory
