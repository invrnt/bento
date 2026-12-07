"""Counters the activity summary is built from (`application/activity.py`)."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime


@dataclass(frozen=True, slots=True)
class FailedUpload:
    job_id: str
    asset_id: str | None
    error: str | None


@dataclass(frozen=True, slots=True)
class FailedBackupSource:
    job_id: str
    source_id: str
    label: str
    failed_files: int


@dataclass(frozen=True, slots=True)
class FailedInboxItem:
    message_id: int
    error_code: str | None


@dataclass(frozen=True, slots=True)
class FailedImport:
    """A finished content import (Android share/SAF) with failed items, until dismissed."""

    import_id: str
    failed_items: int
    error_code: str | None
    """The most common item error (`import_interrupted`, `content_unreadable`, …)."""


@dataclass(frozen=True, slots=True)
class NewDevice:
    """A device this one first learned about through sync, not yet acknowledged by the person."""

    device_id: str
    name: str
    first_seen_at: datetime | None
    introduced_by: str | None


@dataclass(frozen=True, slots=True)
class ActivitySnapshot:
    """Raw counters read from the local database."""

    uploads_running: int = 0
    uploads_queued: int = 0
    derived_pending: int = 0
    upload_bytes_total: int = 0
    upload_bytes_done: int = 0
    """Bytes of the uploads in flight (their confirmed parts)."""
    upload_bytes_completed: int = 0
    """Bytes of the uploads that finished in the current batch (`total` and `done` both include them)."""
    upload_files_completed: int = 0
    """Original files whose upload finished in the current batch."""
    backup_pending_files: int = 0
    backup_pending_bytes: int = 0
    recent_uploaded_bytes: int = 0
    recent_window_seconds: float = 0
    upload_bytes_per_second: int | None = None
    """Live speed of the uploads this process is sending (`upload_meter.bytes_per_second`)."""
    flood_wait_until: datetime | None = None
    """Latest `run_after` of uploads rescheduled for a Telegram flood wait."""
    telegram_flood_wait_until: datetime | None = None
    """`sync_state["telegram.flood_wait_until"]`: any long wait the Telegram client of this device reported."""
    failed_uploads: tuple[FailedUpload, ...] = ()
    failed_backups: tuple[FailedBackupSource, ...] = ()
    failed_inbox: tuple[FailedInboxItem, ...] = ()
    new_devices: tuple[NewDevice, ...] = ()
    failed_imports: tuple[FailedImport, ...] = ()
    worker_failed_at: datetime | None = None
    """The background worker crashed then and has not run cleanly since (`WORKER_FAILURE_KEY`)."""
    worker_error: str | None = None
