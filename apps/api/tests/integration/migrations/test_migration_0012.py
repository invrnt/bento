from __future__ import annotations

import sqlite3
from pathlib import Path

import pytest
from alembic import command

from tests.integration.db.test_migration_0004 import _columns, _config, _tables

BEFORE = "0011_photo_backup"
REVISION = "0012_peer_indexing_ocr_checked"
_ASSET = (
    "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, processing_state,"
    " favorite, created_at, updated_at) VALUES ('asset_old', 'image', 'photos', 'a.jpg', 'a.jpg', 'image/jpeg', 10, ?,"
    " 'indexed', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00')"
)


def test_0012_creates_asset_ocr_checks_cascades_and_downgrades_cleanly(tmp_path: Path) -> None:
    db_path = tmp_path / "db" / "bento.sqlite3"
    db_path.parent.mkdir(parents=True)
    config = _config(db_path)
    command.upgrade(config, BEFORE)
    assert "asset_ocr_checks" not in _tables(db_path)
    with sqlite3.connect(db_path) as connection:
        connection.execute(_ASSET, ("a" * 64,))

    command.upgrade(config, REVISION)

    assert "asset_ocr_checks" in _tables(db_path)
    assert _columns(db_path, "asset_ocr_checks") == {"asset_id", "checked_at"}
    with sqlite3.connect(db_path) as connection:
        connection.execute("PRAGMA foreign_keys = ON")
        connection.execute(
            "INSERT INTO asset_ocr_checks (asset_id, checked_at) "
            "VALUES ('asset_old', '2026-01-02 00:00:00')"
        )
        assert connection.execute(
            "SELECT asset_id, checked_at FROM asset_ocr_checks WHERE asset_id = 'asset_old'"
        ).fetchone() == ("asset_old", "2026-01-02 00:00:00")

        with pytest.raises(sqlite3.IntegrityError):
            connection.execute(
                "INSERT INTO asset_ocr_checks (asset_id, checked_at) "
                "VALUES ('asset_old', '2026-01-03 00:00:00')"
            )

        with pytest.raises(sqlite3.IntegrityError):
            connection.execute(
                "INSERT INTO asset_ocr_checks (asset_id, checked_at) "
                "VALUES ('asset_missing', '2026-01-03 00:00:00')"
            )

        connection.execute("DELETE FROM assets WHERE id = 'asset_old'")
        assert connection.execute("SELECT COUNT(*) FROM asset_ocr_checks").fetchone() == (0,)

    command.downgrade(config, BEFORE)

    assert "asset_ocr_checks" not in _tables(db_path)
    assert "assets" in _tables(db_path)

    command.upgrade(config, "head")
    assert "asset_ocr_checks" in _tables(db_path)
    assert _columns(db_path, "asset_ocr_checks") == {"asset_id", "checked_at"}
