from __future__ import annotations

import sqlite3
from pathlib import Path

from alembic import command

from tests.integration.db.test_migration_0004 import _columns, _config, _indexes, _tables

BEFORE = "0010_text_extraction_backfill"
REVISION = "0011_photo_backup"
_ASSET = (
    "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, processing_state,"
    " favorite, created_at, updated_at) VALUES ('asset_old', 'image', 'photos', 'a.jpg', 'a.jpg', 'image/jpeg', 10, ?,"
    " 'indexed', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00')"
)
_NEW_ASSET_COLUMNS = {
    "taken_offset_min",
    "taken_local",
    "taken_source",
    "width",
    "height",
    "duration_ms",
    "gps_lat",
    "gps_lon",
    "camera_make",
    "camera_model",
    "media_subtype",
    "motion_video_bytes",
    "thumbhash",
    "placement",
    "rotation",
    "replaced_by",
}


def test_0011_upgrades_existing_rows_and_downgrades_cleanly(tmp_path: Path) -> None:
    db_path = tmp_path / "db" / "bento.sqlite3"
    db_path.parent.mkdir(parents=True)
    config = _config(db_path)
    command.upgrade(config, BEFORE)
    with sqlite3.connect(db_path) as connection:
        connection.execute(_ASSET, ("a" * 64,))

    command.upgrade(config, REVISION)

    assert _NEW_ASSET_COLUMNS <= _columns(db_path, "assets")
    assert {"since_ms", "bucket_kind", "one_shot"} <= _columns(db_path, "backup_sources")
    assert {"asset_sources", "backup_seen_buckets", "media_store_cursor"} <= _tables(db_path)
    indexes = _indexes(db_path)
    assert {"ix_assets_timeline", "ix_assets_subtype", "ix_asset_sources_device_id"} <= indexes
    assert "ix_assets_taken_at" not in indexes
    with sqlite3.connect(db_path) as connection:
        # Existing rows: no backfill (D2), defaults for the non-null columns.
        assert connection.execute(
            "SELECT placement, rotation, taken_local, replaced_by FROM assets WHERE id = 'asset_old'"
        ).fetchone() == ("auto", 0, None, None)
        connection.execute("PRAGMA foreign_keys = ON")
        connection.execute(
            "INSERT INTO asset_sources (asset_id, device_id, kind, added_at) "
            "VALUES ('asset_old', 'dev_1', 'phone_folder', '2026-01-01 00:00:00')"
        )
        assert connection.execute("SELECT label FROM asset_sources").fetchone() == ("",)
        connection.execute("DELETE FROM assets WHERE id = 'asset_old'")
        assert connection.execute("SELECT COUNT(*) FROM asset_sources").fetchone() == (0,)

    command.downgrade(config, BEFORE)

    assert not (_NEW_ASSET_COLUMNS & _columns(db_path, "assets"))
    assert not ({"since_ms", "bucket_kind", "one_shot"} & _columns(db_path, "backup_sources"))
    assert not ({"asset_sources", "backup_seen_buckets", "media_store_cursor"} & _tables(db_path))
    assert "ix_assets_taken_at" in _indexes(db_path)

    command.upgrade(config, "head")
