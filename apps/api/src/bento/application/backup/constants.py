"""Backup tuning constants and markers shared by the backup modules."""

from __future__ import annotations

from datetime import timedelta

BACKUP_ROOT_FOLDER = "Respaldo"
MEDIA_STORE_PREFIX = "media_store:"
CAMERA_DEFAULT_LABEL = "Cámara"
BACKUP_SCAN_PRIORITY = 5
BACKUP_UPLOAD_PRIORITY = 6
BACKUP_UPLOAD_BATCH = 20
WATCH_DEBOUNCE_SECONDS = 2.0
# Phone library changes: MediaStore already sends one notification per write, and a new camera photo should be in
# Fotos within about 2 s (photo-backup P2), so these wait much less than filesystem bursts.
MEDIA_WATCH_DEBOUNCE_SECONDS = 0.5
WATCH_MAX_DELAY_SECONDS = 30.0
WATCH_MAX_PATHS = 200
MAX_BANDWIDTH_KBPS = 1_000_000
MAX_LABEL_LENGTH = 255
MAX_PATH_LENGTH = 4096
SETTLE_SECONDS = 3.0
"""Files modified more recently than this are still being written; they wait for the next batch."""
STAGING_RETRY_SECONDS = 5
"""How soon a backup run held back by a full staging area looks again (uploads drain it meanwhile)."""
RECONCILE_INTERVAL = timedelta(hours=12)
"""Full MediaStore bucket listing at most this often; incremental `media_changes` in between."""
MAX_CHANGE_PAGES = 200
SKIP_BEFORE_SINCE = "before_since"
SKIP_VIDEOS = "videos_excluded"
SKIP_REASONS = frozenset({SKIP_BEFORE_SINCE, SKIP_VIDEOS})
"""`backup_files.error_code` of SKIPPED rows that are re-evaluated when the source or policy changes."""

MEDIA_SYNC_SOURCE_ID = "media_store:sync"
"""`backup_scan` payload `source_id` of a phone sync with no source yet (camera auto on an empty roll)."""
