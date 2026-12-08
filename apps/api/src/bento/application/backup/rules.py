"""Pure backup rules: source path validation, labels, skip reasons, per-file decisions, reconcile triggers."""

from __future__ import annotations

from datetime import datetime, timedelta
from pathlib import Path

from bento.application.backup.constants import (
    MAX_LABEL_LENGTH,
    RECONCILE_INTERVAL,
    SKIP_BEFORE_SINCE,
    SKIP_REASONS,
    SKIP_VIDEOS,
)
from bento.domain.backup import BackupFile, BackupFileState, BackupPolicy, BackupSource, BackupSourceKind, MediaItem
from bento.domain.errors import BackupSourceInvalidError, ValidationFailedError
from bento.ports.backup import MediaReconcileState, PathInfo, ScannedFile


def validate_source_path(
    info: PathInfo,
    *,
    data_dir: Path,
    existing: tuple[BackupSource, ...],
    ignore_id: str | None = None,
) -> Path:
    if not info.exists:
        raise BackupSourceInvalidError("not_found")
    if not info.is_dir:
        raise BackupSourceInvalidError("not_directory")
    if info.is_root:
        raise BackupSourceInvalidError("filesystem_root")
    if not info.readable:
        raise BackupSourceInvalidError("not_readable")
    path = info.path
    resolved_data_dir = data_dir.resolve()
    if path == resolved_data_dir or path.is_relative_to(resolved_data_dir):
        raise BackupSourceInvalidError("inside_data_dir")
    for source in existing:
        if source.id == ignore_id or source.kind != BackupSourceKind.FOLDER:
            continue
        other = Path(source.path)
        if path == other:
            raise BackupSourceInvalidError("duplicate")
        if path.is_relative_to(other) or other.is_relative_to(path):
            raise BackupSourceInvalidError("overlap")
    return path


def default_label(path: Path) -> str:
    return (path.name or str(path)).strip()[:MAX_LABEL_LENGTH] or "Carpeta"


def needs_upload(existing: BackupFile | None, scanned: ScannedFile, *, retry_failed: bool) -> bool:
    if existing is None:
        return True
    if existing.size_bytes != scanned.size_bytes or existing.mtime_ns != scanned.mtime_ns:
        return True
    return retry_failed and existing.state == BackupFileState.FAILED


def media_skip_reason(source: BackupSource, item: MediaItem, policy: BackupPolicy) -> str | None:
    """Why a phone item is recorded as SKIPPED instead of backed up, or None."""
    if not policy.include_videos and item.mime_type.lower().startswith("video/"):
        return SKIP_VIDEOS
    if source.since_ms is not None:
        when = item.date_taken_ms or (item.date_modified_s or 0) * 1000
        if when and when < source.since_ms:
            return SKIP_BEFORE_SINCE
    return None


def folder_skip_reason(source: BackupSource, scanned: ScannedFile) -> str | None:
    if source.since_ms is not None and scanned.mtime_ns // 1_000_000 < source.since_ms:
        return SKIP_BEFORE_SINCE
    return None


def decide_file(
    source: BackupSource,
    existing: BackupFile | None,
    scanned: ScannedFile,
    *,
    skip_reason: str | None,
    retry_failed: bool,
    now: datetime,
    source_key: str | None = None,
) -> BackupFile | None:
    """The row to write for a scanned file, or None when the stored row already says it all.

    FREED rows are final; a DONE row is never downgraded to SKIPPED; SKIPPED rows whose reason no longer
    applies (videos turned on, earlier start date) become PENDING. A PENDING row for a changed file keeps the
    previous `asset_id`/`sha256` so the upload can tell an in-place edit (D4) from a new file."""
    if existing is not None and existing.state == BackupFileState.FREED:
        return None
    if skip_reason is not None:
        if existing is not None and existing.state == BackupFileState.DONE:
            return None
        if (
            existing is not None
            and existing.state == BackupFileState.SKIPPED
            and existing.error_code == skip_reason
            and existing.mtime_ns == scanned.mtime_ns
            and existing.size_bytes == scanned.size_bytes
        ):
            return None
        return BackupFile(
            source_id=source.id,
            relative_path=scanned.relative_path,
            size_bytes=scanned.size_bytes,
            mtime_ns=scanned.mtime_ns,
            state=BackupFileState.SKIPPED,
            updated_at=now,
            error_code=skip_reason,
            source_key=source_key,
        )
    revived = existing is not None and existing.state == BackupFileState.SKIPPED and existing.error_code in SKIP_REASONS
    if not revived and not needs_upload(existing, scanned, retry_failed=retry_failed):
        return None
    return BackupFile(
        source_id=source.id,
        relative_path=scanned.relative_path,
        size_bytes=scanned.size_bytes,
        mtime_ns=scanned.mtime_ns,
        state=BackupFileState.PENDING,
        updated_at=now,
        sha256=existing.sha256 if existing is not None else None,
        asset_id=existing.asset_id if existing is not None else None,
        source_key=source_key,
    )


def access_fingerprint(full: bool, partial: bool, location: bool) -> str:
    return f"{int(full)}{int(partial)}{int(location)}"


def needs_full_reconcile(
    *,
    requested: bool,
    cursor: tuple[str, int] | None,
    volume_version: str,
    state: MediaReconcileState,
    access: str,
    now: datetime,
    interval: timedelta = RECONCILE_INTERVAL,
) -> bool:
    """Full bucket listing when asked, with no cursor, on a volume version change, after a media-permission
    change, or when the last one is older than `interval` (also covers "app open after > 12 h")."""
    return (
        requested
        or cursor is None
        or cursor[0] != volume_version
        or state.access != access
        or state.last_full_at is None
        or now - state.last_full_at >= interval
    )


def validate_since(since_ms: int | None) -> None:
    if since_ms is not None and since_ms < 0:
        raise ValidationFailedError("Backup start point is out of range", {"minimum": 0})


def clean_label(label: str | None) -> str | None:
    if label is None:
        return None
    cleaned = " ".join(label.replace("/", " ").replace("\\", " ").split())[:MAX_LABEL_LENGTH]
    return cleaned or None


def is_excluded(path: Path, exclude: tuple[Path, ...]) -> bool:
    return any(path == item or path.is_relative_to(item) for item in exclude)


def media_relative_path(item: MediaItem) -> str:
    name = item.display_name.replace("/", "_").replace("\x00", "").strip() or item.media_id
    return name[:MAX_LABEL_LENGTH]
