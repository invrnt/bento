"""Topics of the library change stream (`GET /events`)."""

from __future__ import annotations

from enum import StrEnum


class ChangeTopic(StrEnum):
    LIBRARY = "library"
    """Assets, folders, albums, album items, thumbnails: refetch Drive, Photos, albums, search."""
    JOBS = "jobs"
    """Background jobs (uploads, OCR, thumbnails): refetch `/jobs`, `/activity`, `/backup/status`."""
    IMPORTS = "imports"
    """Android content imports: refetch `/android/imports/{id}`, `/activity`."""
    SYNC = "sync"
    """Sync, vault and device registry state: refetch `/sync/status`, `/vault`, `/devices`, `/activity`."""
