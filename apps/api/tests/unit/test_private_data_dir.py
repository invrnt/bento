"""The data directory holds the plaintext catalog and blob cache: Bento creates it owner-only."""

from __future__ import annotations

import os
import stat
from pathlib import Path

import pytest

from bento.infrastructure.db.migrate import DATA_DIR_LAYOUT, create_private_dir, prepare_data_dir
from bento.infrastructure.settings import Settings

posix_only = pytest.mark.skipif(os.name != "posix", reason="POSIX permission bits")


def _mode(path: Path) -> int:
    return stat.S_IMODE(path.stat().st_mode)


@posix_only
def test_prepare_data_dir_creates_an_owner_only_tree_under_a_permissive_umask(tmp_path: Path) -> None:
    data_dir = tmp_path / "parent" / "data"
    previous = os.umask(0o022)
    try:
        database_path = prepare_data_dir(Settings(data_dir=str(data_dir)))
    finally:
        os.umask(previous)

    assert database_path == data_dir / "db" / "bento.sqlite3"
    assert _mode(data_dir) == 0o700
    assert all(_mode(data_dir / child) == 0o700 for child in DATA_DIR_LAYOUT)
    assert _mode(tmp_path / "parent") == 0o755


@posix_only
def test_existing_directories_keep_their_mode(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    data_dir.mkdir()
    data_dir.chmod(0o750)

    create_private_dir(data_dir)
    prepare_data_dir(Settings(data_dir=str(data_dir)))

    assert _mode(data_dir) == 0o750
    assert _mode(data_dir / "cache") == 0o700
