"""Tests for the shared pytest SQLite/Alembic test speedups in `tests/conftest.py`."""

from __future__ import annotations

import sqlite3
from pathlib import Path

import pytest
from alembic import command
from alembic.config import Config
from sqlalchemy import text

from bento.adapters.db.engine import create_sqlite_engine, sqlite_url
from bento.infrastructure.db.migrate import head_revision


def test_sqlite_connections_use_fast_synchronous_pragma_in_tests(tmp_path: Path) -> None:
    engine = create_sqlite_engine(sqlite_url(tmp_path / "fast.sqlite3"))
    try:
        with engine.connect() as conn:
            synchronous = conn.execute(text("PRAGMA synchronous")).scalar_one()
            foreign_keys = conn.execute(text("PRAGMA foreign_keys")).scalar_one()
        assert synchronous == 0
        assert foreign_keys == 1
    finally:
        engine.dispose()


def test_alembic_upgrade_head_produces_valid_migrated_catalog(tmp_path: Path) -> None:
    db_path = tmp_path / "catalog.sqlite3"
    api_root = Path(__file__).resolve().parents[2]
    config = Config()
    config.set_main_option("script_location", str(api_root / "migrations"))
    config.set_main_option("sqlalchemy.url", sqlite_url(db_path))

    command.upgrade(config, "head")

    conn = sqlite3.connect(db_path)
    try:
        version = conn.execute("SELECT version_num FROM alembic_version").fetchone()
    finally:
        conn.close()
    assert version is not None
    assert version[0] == head_revision(api_root / "migrations")


@pytest.mark.real_migrations
def test_real_migrations_marker_runs_full_alembic_upgrade(tmp_path: Path) -> None:
    db_path = tmp_path / "real.sqlite3"
    api_root = Path(__file__).resolve().parents[2]
    config = Config()
    config.set_main_option("script_location", str(api_root / "migrations"))
    config.set_main_option("sqlalchemy.url", sqlite_url(db_path))

    command.upgrade(config, "head")

    conn = sqlite3.connect(db_path)
    try:
        version = conn.execute("SELECT version_num FROM alembic_version").fetchone()
    finally:
        conn.close()
    assert version is not None
    assert version[0] == head_revision(api_root / "migrations")
