from __future__ import annotations

import importlib.util
import sqlite3
from pathlib import Path
from types import ModuleType

from alembic import command
from alembic.autogenerate import compare_metadata
from alembic.migration import MigrationContext
from sqlalchemy import create_engine
from tests.integration.db.test_migration_0004 import _columns, _config, _diff_table, _indexes, _tables

from bento.adapters.db.engine import sqlite_url
from bento.adapters.db.models import Base
from bento.domain.sync_state import SPACE_SCOPED_KEYS, SPACE_SCOPED_PREFIXES

BEFORE = "0014_job_abandoned_count"
AFTER = "0015_spaces"
TS = "2026-01-01 00:00:00.000000"

SPACE_TABLES = (
    "folders",
    "assets",
    "albums",
    "blob_refs",
    "thumbnail_packs",
    "upload_sessions",
    "backup_sources",
    "content_imports",
    "sync_outbox",
)
AUTHORED_TABLES = ("folders", "assets", "albums")
REKEYED = {
    "sync_field_clocks": ["space_id", "entity", "entity_id", "field"],
    "sync_purged": ["space_id", "entity", "entity_id"],
    "sync_applied_batches": ["space_id", "batch_id"],
}
NEW_TABLES = {
    "spaces",
    "space_members",
    "space_invites",
    "space_invite_requests",
    "space_joins",
    "space_events",
    "space_sync_state",
}
MOVED_KEYS = {
    "last_applied_message_id": "41",
    "epoch_floor": '{"epoch": 2, "message_id": 30}',
    "bootstrap": '{"done": 1, "total": 4}',
    "loop": '{"state": "idle"}',
    "own_batch_message_ids": "[40]",
    "vault.layout": '{"vault_id": "vlt_x"}',
    "vault.keyring_revision": "3",
    "vault.header_cleanup_after.vlt_x": "2026-02-01T00:00:00+00:00",
    "inbox.cursor.vlt_x": "12",
}
DEVICE_KEYS = {
    "last_hlc": "1767268800000:0:dev_a",
    "capture": '{"vault_id": "vlt_x", "device_id": "dev_a"}',
    "device_removed": "{}",
    "clock_skew": '{"skew_ms": 0}',
    "pending_index:asset_1": "{}",
    "vaultish": "stays",  # not the `vault.` prefix
    "inbox.cursorless": "stays",
}

_SEED = (
    f"INSERT INTO folders (id, name, parent_id, created_at, updated_at) VALUES ('fld_root', 'Docs', NULL, '{TS}', '{TS}')",
    f"INSERT INTO folders (id, name, parent_id, created_at, updated_at) VALUES ('fld_sub', 'Sub', 'fld_root', '{TS}', '{TS}')",
    *(
        "INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256,"
        f" processing_state, favorite, created_at, updated_at) VALUES ('{asset}', 'image', 'photos', {folder},"
        f" '{asset}.jpg', '{asset}.jpg', 'image/jpeg', 10, '{'a' * 64}', 'indexed', 0, '{TS}', '{TS}')"
        for asset, folder in (("asset_1", "NULL"), ("asset_2", "'fld_sub'"))
    ),
    f"INSERT INTO albums (id, title, created_at, updated_at) VALUES ('alb_1', 'Viaje', '{TS}', '{TS}')",
    f"INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('alb_1', 'asset_1', '{TS}')",
    "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, encryption_mode, created_at)"
    f" VALUES ('blob_1', 'asset_1', 'telegram', 'original', 'vault/blob_1', 10, 'none', '{TS}')",
    "INSERT INTO blob_parts (blob_ref_id, part_index, channel_id, message_id, size_bytes)"
    " VALUES ('blob_1', 0, '-1001', '5', 6), ('blob_1', 1, '-1001', '6', 4)",
    f"INSERT INTO thumbnail_packs (id, blob_ref_id, entry_count, created_at) VALUES ('pack_1', 'blob_1', 1, '{TS}')",
    "INSERT INTO upload_sessions (id, source_path, blob_kind, epoch, file_salt, nonce_prefix, segment_size,"
    " plaintext_size, ciphertext_size, completed_parts, state, created_at, updated_at) VALUES ('up_1', '/tmp/a',"
    f" 'original', 1, x'00', x'01', 64, 10, 26, '[]', 'active', '{TS}', '{TS}')",
    f"INSERT INTO backup_sources (id, path, label, created_at, updated_at) VALUES ('src_1', '/p', 'P', '{TS}', '{TS}')",
    f"INSERT INTO content_imports (id, owner, created_at) VALUES ('imp_1', 'proc', '{TS}')",
    *(
        "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at)"
        f" VALUES ('op_{index}', 'h{index}', 'asset', 'asset_1', 'upsert', '{{}}', 2, '{TS}')"
        for index in range(1, 4)
    ),
    "DELETE FROM sync_outbox WHERE seq = 3",
    "INSERT INTO sync_field_clocks (entity, entity_id, field, hlc)"
    " VALUES ('asset', 'asset_1', 'filename', 'h1'), ('asset', 'asset_1', 'favorite', 'h2')",
    f"INSERT INTO sync_purged (entity, entity_id, hlc, purged_at) VALUES ('asset', 'asset_old', 'h0', '{TS}')",
    f"INSERT INTO sync_applied_batches (batch_id, message_id, applied_at) VALUES ('bat_1', 40, '{TS}')",
)
COUNTS = {
    "folders": 2,
    "assets": 2,
    "albums": 1,
    "album_assets": 1,
    "blob_refs": 1,
    "blob_parts": 2,
    "thumbnail_packs": 1,
    "upload_sessions": 1,
    "backup_sources": 1,
    "content_imports": 1,
    "sync_outbox": 2,
    "sync_field_clocks": 2,
    "sync_purged": 1,
    "sync_applied_batches": 1,
}


def _seeded(tmp_path: Path) -> Path:
    db_path = tmp_path / "bento.sqlite3"
    command.upgrade(_config(db_path), BEFORE)
    with sqlite3.connect(db_path) as connection:
        for statement in _SEED:
            connection.execute(statement)
        connection.executemany(
            "INSERT INTO sync_state (key, value, updated_at) VALUES (?, ?, ?)",
            [(key, value, TS) for key, value in {**MOVED_KEYS, **DEVICE_KEYS}.items()],
        )
    return db_path


def _counts(db_path: Path) -> dict[str, int]:
    with sqlite3.connect(db_path) as connection:
        return {table: connection.execute(f"SELECT count(*) FROM {table}").fetchone()[0] for table in COUNTS}


def _primary_key(db_path: Path, table: str) -> list[str]:
    with sqlite3.connect(db_path) as connection:
        rows = [row for row in connection.execute(f"PRAGMA table_info({table})") if row[5]]
    return [row[1] for row in sorted(rows, key=lambda row: row[5])]


def _sync_state(db_path: Path) -> dict[str, str]:
    with sqlite3.connect(db_path) as connection:
        return dict(connection.execute("SELECT key, value FROM sync_state").fetchall())


def _insert_op(connection: sqlite3.Connection, op_id: str) -> int:
    cursor = connection.execute(
        "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at)"
        f" VALUES ('{op_id}', 'h', 'asset', 'asset_1', 'upsert', '{{}}', 2, '{TS}')"
    )
    assert cursor.lastrowid is not None
    return cursor.lastrowid


def _outbox_sql(db_path: Path) -> str:
    with sqlite3.connect(db_path) as connection:
        return connection.execute("SELECT sql FROM sqlite_master WHERE name = 'sync_outbox'").fetchone()[0]


def test_0015_moves_every_existing_row_into_the_personal_space(tmp_path: Path) -> None:
    db_path = _seeded(tmp_path)

    command.upgrade(_config(db_path), AFTER)

    assert _tables(db_path) >= NEW_TABLES
    assert _counts(db_path) == COUNTS
    with sqlite3.connect(db_path) as connection:
        for table in (*SPACE_TABLES, *REKEYED):
            assert connection.execute(f"SELECT DISTINCT space_id FROM {table}").fetchall() == [("personal",)], table
        for table in AUTHORED_TABLES:
            assert connection.execute(
                f"SELECT count(*) FROM {table} WHERE added_by_user_id IS NOT NULL OR deleted_by_user_id IS NOT NULL"
            ).fetchone() == (0,)
        assert connection.execute(
            "SELECT id, kind, role, state, name, color, notify, created_at IS NOT NULL FROM spaces"
        ).fetchall() == [("personal", "personal", "owner", "active", None, None, 1, 1)]
        moved = connection.execute("SELECT space_id, key, value, updated_at FROM space_sync_state").fetchall()
        assert sorted(moved) == sorted(("personal", key, value, TS) for key, value in MOVED_KEYS.items())
        assert connection.execute("SELECT folder_id FROM assets WHERE id = 'asset_2'").fetchone() == ("fld_sub",)
        assert connection.execute("SELECT parent_id FROM folders WHERE id = 'fld_sub'").fetchone() == ("fld_root",)
    assert _sync_state(db_path) == DEVICE_KEYS
    assert {f"ix_{table}_space_id" for table in SPACE_TABLES} | {"ix_space_invites_space_id"} <= _indexes(db_path)
    for table, key in REKEYED.items():
        assert _primary_key(db_path, table) == key


def test_0015_keeps_the_outbox_autoincrement_and_scopes_applied_batches(tmp_path: Path) -> None:
    db_path = _seeded(tmp_path)

    command.upgrade(_config(db_path), AFTER)

    assert "AUTOINCREMENT" in _outbox_sql(db_path)
    with sqlite3.connect(db_path) as connection:
        assert _insert_op(connection, "op_4") == 4  # seq 3 was deleted before the upgrade and is never reused
        connection.execute("DELETE FROM sync_outbox WHERE seq = 4")
        assert _insert_op(connection, "op_5") == 5
        assert connection.execute("SELECT space_id FROM sync_outbox WHERE op_id = 'op_5'").fetchone() == ("personal",)
        connection.execute(
            f"INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at)"
            f" VALUES ('spc_family', 'bat_1', 7, '{TS}')"
        )
        assert connection.execute("SELECT count(*) FROM sync_applied_batches WHERE batch_id = 'bat_1'").fetchone() == (
            2,
        )


def test_0015_upgrades_an_empty_database(tmp_path: Path) -> None:
    db_path = tmp_path / "bento.sqlite3"

    command.upgrade(_config(db_path), AFTER)

    assert _tables(db_path) >= NEW_TABLES
    assert "AUTOINCREMENT" in _outbox_sql(db_path)
    with sqlite3.connect(db_path) as connection:
        assert connection.execute("SELECT id FROM spaces").fetchall() == [("personal",)]
        assert connection.execute("SELECT count(*) FROM space_sync_state").fetchone() == (0,)
    for table in SPACE_TABLES:
        assert "space_id" in _columns(db_path, table)


def test_0015_downgrade_restores_the_0014_schema_and_rows(tmp_path: Path) -> None:
    db_path = _seeded(tmp_path)
    config = _config(db_path)
    command.upgrade(config, AFTER)
    with sqlite3.connect(db_path) as connection:
        _insert_op(connection, "op_4")
        connection.execute("DELETE FROM sync_outbox WHERE seq = 4")
        connection.execute(
            "INSERT INTO spaces (id, kind, role, state, notify, created_at, updated_at)"
            f" VALUES ('spc_family', 'shared', 'member', 'active', 1, '{TS}', '{TS}')"
        )
        connection.execute(
            "INSERT INTO albums (id, title, created_at, updated_at, space_id)"
            f" VALUES ('alb_family', 'Familia', '{TS}', '{TS}', 'spc_family')"
        )
        connection.execute(
            "INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at)"
            f" VALUES ('spc_family', 'bat_1', 7, '{TS}')"
        )
        connection.execute(
            f"INSERT INTO space_sync_state (space_id, key, value, updated_at) VALUES ('spc_family', 'loop', '{{}}', '{TS}')"
        )

    command.downgrade(config, BEFORE)

    assert not NEW_TABLES & _tables(db_path)
    assert _counts(db_path) == COUNTS
    for table in SPACE_TABLES:
        assert not {"space_id", "added_by_user_id", "deleted_by_user_id"} & _columns(db_path, table)
    assert not {f"ix_{table}_space_id" for table in SPACE_TABLES} & _indexes(db_path)
    for table, key in REKEYED.items():
        assert _primary_key(db_path, table) == key[1:]
    assert _sync_state(db_path) == {**MOVED_KEYS, **DEVICE_KEYS}
    assert "AUTOINCREMENT" in _outbox_sql(db_path)
    with sqlite3.connect(db_path) as connection:
        assert connection.execute("SELECT message_id FROM sync_applied_batches").fetchall() == [(40,)]
        assert connection.execute("SELECT parent_id FROM folders WHERE id = 'fld_sub'").fetchone() == ("fld_root",)
        assert _insert_op(connection, "op_5") == 5

    command.upgrade(config, AFTER)
    assert _counts(db_path) == {**COUNTS, "sync_outbox": 3}


def test_frozen_space_scoped_keys_match_the_domain() -> None:
    migration = _load_migration()
    assert set(migration._SPACE_SCOPED_KEYS) == SPACE_SCOPED_KEYS
    assert SPACE_SCOPED_PREFIXES == ("vault.", "inbox.cursor.")
    assert "substr(key, 1, 6) = 'vault.'" in migration._SPACE_SCOPED_WHERE
    assert "substr(key, 1, 13) = 'inbox.cursor.'" in migration._SPACE_SCOPED_WHERE


def test_0015_schema_matches_the_orm_models(tmp_path: Path) -> None:
    db_path = tmp_path / "bento.sqlite3"
    command.upgrade(_config(db_path), "head")  # later migrations keep these tables in step with the ORM
    engine = create_engine(sqlite_url(db_path))
    try:
        with engine.connect() as connection:
            context = MigrationContext.configure(connection, opts={"compare_type": True})
            diffs = compare_metadata(context, Base.metadata)
    finally:
        engine.dispose()

    touched = NEW_TABLES | set(SPACE_TABLES) | set(REKEYED)
    assert [diff for diff in diffs if _diff_table(diff) in touched] == []


def _load_migration() -> ModuleType:
    path = Path(__file__).parents[3] / "migrations" / "versions" / "0015_spaces.py"
    spec = importlib.util.spec_from_file_location("migration_0015_spaces", path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module
