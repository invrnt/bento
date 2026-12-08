"""Shared test setup.

API tests talk to the app the way the Bento web client does: a loopback `Host` and the
`X-Bento-Client: web` header that the headless request guard requires on unsafe methods. Tests about
the guard itself pass their own `base_url` and `headers`.

Speedups applied uniformly in tests (zero production-code changes):
- Fast SQLite PRAGMAs (`synchronous=OFF`, `temp_store=MEMORY`) registered via SQLAlchemy engine hook
  (disable with `BENTO_TEST_REAL_SQLITE_SYNC=1`).
- Per-worker pre-migrated SQLite template cloned on `alembic.command.upgrade(cfg, "head")` for empty
  catalogs; migration test files and `@pytest.mark.real_migrations` always run real Alembic upgrades.
- Heavy suites (`tests/api`, `tests/integration`) scheduled ahead of fast unit tests so
  `pytest-xdist --dist worksteal` avoids a long tail.

`BENTO_TEST_TARGET=rust` runs `tests/api` against the Rust engine instead (`tests/rust_target.py`).
"""

from __future__ import annotations

import os
import shutil
import sqlite3
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest
from alembic import command as alembic_command
from alembic.config import Config as AlembicConfig
from sqlalchemy import Engine, event
from sqlalchemy.engine.url import make_url
from sqlalchemy.exc import ArgumentError
from starlette.testclient import TestClient

WEB_CLIENT_BASE_URL = "http://127.0.0.1"
WEB_CLIENT_HEADERS = {"X-Bento-Client": "web"}

_API_ROOT = Path(__file__).resolve().parents[1]
_DEFAULT_MIGRATIONS_DIR = (_API_ROOT / "migrations").resolve()
_REAL_ALEMBIC_UPGRADE = alembic_command.upgrade


@dataclass
class _TemplateState:
    enabled: bool = True
    db_path: Path | None = None


_STATE = _TemplateState()


def _fast_test_sqlite_pragmas(dbapi_connection: object, _connection_record: object) -> None:
    if os.environ.get("BENTO_TEST_REAL_SQLITE_SYNC") == "1":
        return
    if not isinstance(dbapi_connection, sqlite3.Connection):
        return
    cursor = dbapi_connection.cursor()
    try:
        cursor.execute("PRAGMA synchronous=OFF")
        cursor.execute("PRAGMA temp_store=MEMORY")
    finally:
        cursor.close()


event.listen(Engine, "connect", _fast_test_sqlite_pragmas)


def _ensure_template_db(tmp_path_factory: pytest.TempPathFactory) -> Path:
    if _STATE.db_path is not None and _STATE.db_path.is_file():
        return _STATE.db_path
    template_dir = tmp_path_factory.mktemp("alembic-template")
    template_db = template_dir / "head.sqlite3"
    # Programmatic Config() avoids alembic.ini's logging.config.fileConfig (which disables existing loggers).
    config = AlembicConfig()
    config.set_main_option("script_location", str(_DEFAULT_MIGRATIONS_DIR))
    config.set_main_option("sqlalchemy.url", f"sqlite:///{template_db.resolve().as_posix()}")
    _REAL_ALEMBIC_UPGRADE(config, "head")
    # Ensure a clean single-file snapshot with no -wal/-shm sidecars.
    conn = sqlite3.connect(template_db)
    try:
        conn.execute("PRAGMA journal_mode=DELETE")
        conn.commit()
    finally:
        conn.close()
    _STATE.db_path = template_db
    return template_db


def _resolve_sqlite_target(config: AlembicConfig) -> Path | None:
    raw_url = config.get_main_option("sqlalchemy.url")
    if not raw_url:
        return None
    try:
        url = make_url(raw_url)
    except ArgumentError:
        return None
    if not url.drivername.startswith("sqlite") or not url.database or url.database == ":memory:":
        return None
    script_loc = config.get_main_option("script_location")
    if not script_loc:
        return None
    try:
        resolved_loc = Path(script_loc).resolve()
    except OSError:
        return None
    if resolved_loc != _DEFAULT_MIGRATIONS_DIR:
        return None
    return Path(url.database)


def _is_migration_test(node: pytest.Item) -> bool:
    if node.get_closest_marker("real_migrations") is not None:
        return True
    path = Path(str(node.path))
    return "migrations" in path.parts or path.name.startswith("test_migration")


def pytest_configure(config: pytest.Config) -> None:
    config.addinivalue_line(
        "markers",
        "real_migrations: run full Alembic migrations instead of cloning the per-worker template DB",
    )
    config.addinivalue_line(
        "markers",
        "python_only: needs Python internals; skipped when BENTO_TEST_TARGET=rust (tests/rust_target.py)",
    )
    if os.environ.get("BENTO_TEST_TARGET", "").strip().lower() == "rust":
        from tests import rust_target

        rust_target.install(config, base_url=WEB_CLIENT_BASE_URL, headers=WEB_CLIENT_HEADERS)


def pytest_collection_modifyitems(items: list[pytest.Item]) -> None:
    """Schedule heaviest tests ahead of fast unit tests so xdist worksteal avoids a straggler tail."""

    def _bucket(item: pytest.Item) -> int:
        path = Path(str(item.path))
        name = path.name
        if name in {"test_cli_e2e_fake_telegram.py", "test_remote_fake_cloud.py"}:
            return 0
        parts = path.parts
        if "cli" in parts or "smoke" in parts:
            return 1
        if "api" in parts:
            return 2
        if "integration" in parts:
            return 3
        return 4

    items.sort(key=_bucket)


@pytest.fixture(scope="session", autouse=True)
def _alembic_template_upgrade(tmp_path_factory: pytest.TempPathFactory) -> Iterator[None]:
    if os.environ.get("BENTO_TEST_REAL_MIGRATIONS") == "1":
        yield
        return

    def _fast_upgrade(
        config: AlembicConfig,
        revision: str,
        sql: bool = False,
        tag: str | None = None,
    ) -> None:
        if _STATE.enabled and revision == "head" and not sql and tag is None:
            target = _resolve_sqlite_target(config)
            if target is not None and (not target.exists() or target.stat().st_size == 0):
                template = _ensure_template_db(tmp_path_factory)
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(template, target)
                return
        _REAL_ALEMBIC_UPGRADE(config, revision, sql=sql, tag=tag)

    alembic_command.upgrade = _fast_upgrade  # type: ignore[assignment]
    try:
        yield
    finally:
        alembic_command.upgrade = _REAL_ALEMBIC_UPGRADE  # type: ignore[assignment]


@pytest.fixture(autouse=True)
def _migration_template_scope(request: pytest.FixtureRequest) -> Iterator[None]:
    previous = _STATE.enabled
    _STATE.enabled = not _is_migration_test(request.node)
    try:
        yield
    finally:
        _STATE.enabled = previous


@pytest.fixture(autouse=True)
def _web_client_defaults(monkeypatch: pytest.MonkeyPatch) -> None:
    original = TestClient.__init__

    def init(self: TestClient, app: Any, base_url: str = WEB_CLIENT_BASE_URL, *args: Any, **kwargs: Any) -> None:
        kwargs.setdefault("headers", dict(WEB_CLIENT_HEADERS))
        original(self, app, base_url, *args, **kwargs)

    monkeypatch.setattr(TestClient, "__init__", init)
