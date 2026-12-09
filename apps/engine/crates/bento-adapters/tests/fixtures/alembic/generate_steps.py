"""Usage (from apps/api): uv run python <this file> <out dir>.

Capture the SQL each Alembic step runs (online, SQLite) and write it as Rust migration scripts."""

import itertools
import re
import sys
import tempfile
from pathlib import Path

from alembic import command
from alembic.config import Config
from alembic.script import ScriptDirectory
from sqlalchemy import event
from sqlalchemy.engine import Engine

# This file lives in apps/engine/crates/bento-adapters/tests/fixtures/alembic/.
API = Path(__file__).resolve().parents[6] / "api"
out_dir = Path(sys.argv[1])
out_dir.mkdir(parents=True, exist_ok=True)
log = []


@event.listens_for(Engine, "before_cursor_execute")
def _log(conn, cursor, statement, parameters, context, executemany):
    log.append(statement.strip())


SKIP = re.compile(
    r"^(PRAGMA |SELECT sql FROM|SELECT name FROM|SELECT alembic_version|UPDATE alembic_version|INSERT INTO alembic_version|CREATE TABLE alembic_version)"
)
HOOKS = [
    ("0009_smart_search", "SELECT id, provider, dimensions FROM asset_embeddings", "backfill_legacy_space_ids"),
    ("0009_smart_search", "SELECT key, value FROM settings", "rewrite_embedding_settings"),
    ("0010_text_extraction_backfill", "SELECT 1 FROM assets", "queue_text_backfill"),
    ("0015_spaces", "INSERT INTO spaces ", "insert_personal_space"),
]
cfg = Config()
cfg.set_main_option("script_location", str(API / "migrations"))
script = ScriptDirectory.from_config(cfg)
revs = [r.revision for r in reversed(list(script.walk_revisions()))]
with tempfile.TemporaryDirectory(dir=out_dir.parent) as tmp:
    cfg.set_main_option("sqlalchemy.url", f"sqlite:///{tmp}/steps.sqlite3")
    command.upgrade(cfg, revs[0])
    for previous, rev in itertools.pairwise(revs):
        log.clear()
        command.upgrade(cfg, rev)
        lines = [
            f"-- `{previous}` -> `{rev}`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies",
            "-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.",
        ]
        for statement in log:
            hook = next((name for r, prefix, name in HOOKS if r == rev and statement.startswith(prefix)), None)
            if hook:
                lines.append(f"-- rust: {hook}")
            elif not SKIP.match(statement):
                lines.append(statement + ";")
        (out_dir / f"{rev}.sql").write_text("\n".join(lines) + "\n")
