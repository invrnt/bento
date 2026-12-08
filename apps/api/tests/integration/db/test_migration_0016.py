from __future__ import annotations

import sqlite3
from pathlib import Path

from alembic import command
from tests.integration.db.test_migration_0004 import _columns, _config

BEFORE = "0015_spaces"
REVISION = "0016_folder_pin_position"


def test_0016_adds_nullable_folder_pin_position_and_downgrades_cleanly(tmp_path: Path) -> None:
    db_path = tmp_path / "db" / "bento.sqlite3"
    db_path.parent.mkdir(parents=True)
    config = _config(db_path)
    command.upgrade(config, BEFORE)
    with sqlite3.connect(db_path) as connection:
        connection.execute(
            "INSERT INTO folders (id, name, parent_id, created_at, updated_at) "
            "VALUES ('folder_old', 'Docs', NULL, '2026-01-01 00:00:00', '2026-01-01 00:00:00')"
        )

    command.upgrade(config, REVISION)

    assert "pin_position" in _columns(db_path, "folders")
    with sqlite3.connect(db_path) as connection:
        assert connection.execute("SELECT pin_position FROM folders WHERE id = 'folder_old'").fetchone() == (None,)
        connection.execute("UPDATE folders SET pin_position = 1.5 WHERE id = 'folder_old'")
        assert connection.execute("SELECT name, pin_position FROM folders").fetchall() == [("Docs", 1.5)]

    command.downgrade(config, BEFORE)

    assert "pin_position" not in _columns(db_path, "folders")
    with sqlite3.connect(db_path) as connection:
        assert connection.execute("SELECT id, name FROM folders").fetchall() == [("folder_old", "Docs")]
