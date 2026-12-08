from __future__ import annotations

import sqlite3
from pathlib import Path

from alembic import command
from tests.integration.db.test_migration_0004 import _columns, _config

_JOB = (
    "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, created_at, updated_at)"
    " VALUES ('job_old', 'thumbnail', 'running', 1, '{}', 0, 3, '2026-01-01 00:00:00', '2026-01-01 00:00:00')"
)


def test_0014_adds_the_abandoned_count_and_downgrades_cleanly(tmp_path: Path) -> None:
    db_path = tmp_path / "bento.sqlite3"
    config = _config(db_path)
    command.upgrade(config, "0013_thumbnail_packs")
    with sqlite3.connect(db_path) as connection:
        connection.execute(_JOB)

    command.upgrade(config, "0014_job_abandoned_count")

    assert "abandoned" in _columns(db_path, "jobs")
    with sqlite3.connect(db_path) as connection:
        assert connection.execute("SELECT abandoned FROM jobs WHERE id = 'job_old'").fetchone() == (0,)

    command.downgrade(config, "0013_thumbnail_packs")

    assert "abandoned" not in _columns(db_path, "jobs")
    with sqlite3.connect(db_path) as connection:
        assert connection.execute("SELECT id, status FROM jobs").fetchall() == [("job_old", "running")]
