"""spaces: the personal vault becomes the space `personal`

Revision ID: 0015_spaces
Revises: 0014_job_abandoned_count

Contract: `docs/api/shared-spaces-contract.md` § 2. Adds the space tables, a `space_id` routing column (default
`personal`) on every library table and on the outbox, puts `space_id` first in the primary keys of the sync clock,
purge and applied-batch tables, moves the vault-scoped `sync_state` keys to `space_sync_state` under `personal`, and
inserts the `personal` row. Every existing row is kept and lands in the personal space.

The key list and prefixes are frozen copies of `domain.sync_state.SPACE_SCOPED_KEYS` / `SPACE_SCOPED_PREFIXES`.
"""

from __future__ import annotations

from datetime import UTC, datetime

import sqlalchemy as sa
from alembic import op

revision = "0015_spaces"
down_revision = "0014_job_abandoned_count"
branch_labels = None
depends_on = None

_PERSONAL = "personal"
_SPACE_TABLES = (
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
_AUTHORED_TABLES = ("folders", "assets", "albums")
_SPACE_SCOPED_KEYS = (
    "initial_publish",
    "last_applied_message_id",
    "epoch_floor",
    "removed_device_ids",
    "last_push_at",
    "last_pull_at",
    "ops_since_snapshot",
    "last_snapshot_at",
    "bootstrap",
    "snapshot_requested_at",
    "skipped_messages",
    "last_skipped",
    "skipped_ops",
    "own_batch_message_ids",
    "loop",
)
_SPACE_SCOPED_WHERE = "key IN ({keys}) OR substr(key, 1, 6) = 'vault.' OR substr(key, 1, 13) = 'inbox.cursor.'".format(
    keys=", ".join(f"'{key}'" for key in _SPACE_SCOPED_KEYS)
)

_spaces = sa.table(
    "spaces",
    sa.column("id", sa.String()),
    sa.column("kind", sa.String()),
    sa.column("role", sa.String()),
    sa.column("state", sa.String()),
    sa.column("notify", sa.Boolean()),
    sa.column("created_at", sa.DateTime(timezone=True)),
    sa.column("updated_at", sa.DateTime(timezone=True)),
)


def _timestamp(name: str, *, nullable: bool = False) -> sa.Column:
    return sa.Column(name, sa.DateTime(timezone=True), nullable=nullable)


def _space_pk() -> sa.Column:
    return sa.Column("space_id", sa.String(length=64), primary_key=True)


def _field_clock_columns(*, scoped: bool) -> list[sa.Column]:
    return [
        *([_space_pk()] if scoped else []),
        sa.Column("entity", sa.String(length=32), primary_key=True),
        sa.Column("entity_id", sa.String(length=160), primary_key=True),
        sa.Column("field", sa.String(length=64), primary_key=True),
        sa.Column("hlc", sa.String(length=96), nullable=False),
    ]


def _purged_columns(*, scoped: bool) -> list[sa.Column]:
    return [
        *([_space_pk()] if scoped else []),
        sa.Column("entity", sa.String(length=32), primary_key=True),
        sa.Column("entity_id", sa.String(length=160), primary_key=True),
        sa.Column("hlc", sa.String(length=96), nullable=False),
        _timestamp("purged_at"),
    ]


def _applied_batch_columns(*, scoped: bool) -> list[sa.Column]:
    return [
        *([_space_pk()] if scoped else []),
        sa.Column("batch_id", sa.String(length=64), primary_key=True),
        sa.Column("message_id", sa.BigInteger(), nullable=False),
        _timestamp("applied_at"),
    ]


_REKEYED = {
    "sync_field_clocks": _field_clock_columns,
    "sync_purged": _purged_columns,
    "sync_applied_batches": _applied_batch_columns,
}


def _rebuild(table: str, *, scoped: bool) -> None:
    """Recreate `table` with (scoped) or without `space_id` in its primary key, copying the personal rows."""
    columns = _REKEYED[table](scoped=scoped)
    names = [column.name for column in columns if column.name != "space_id"]
    listed = ", ".join(names)
    temporary = f"_tmp_0015_{table}"
    op.create_table(temporary, *columns)
    if scoped:
        op.execute(f"INSERT INTO {temporary} (space_id, {listed}) SELECT '{_PERSONAL}', {listed} FROM {table}")
    else:
        op.execute(f"INSERT INTO {temporary} ({listed}) SELECT {listed} FROM {table} WHERE space_id = '{_PERSONAL}'")
    op.drop_table(table)
    op.rename_table(temporary, table)


def upgrade() -> None:
    op.create_table(
        "spaces",
        sa.Column("id", sa.String(length=64), primary_key=True),
        sa.Column("kind", sa.String(length=16), nullable=False),
        sa.Column("name", sa.String(length=255), nullable=True),
        sa.Column("color", sa.String(length=16), nullable=True),
        sa.Column("role", sa.String(length=16), nullable=False),
        sa.Column("owner_user_id", sa.BigInteger(), nullable=True),
        sa.Column("files_channel_id", sa.BigInteger(), nullable=True),
        sa.Column("sync_channel_id", sa.BigInteger(), nullable=True),
        sa.Column("state", sa.String(length=16), nullable=False, server_default="active"),
        _timestamp("created_at"),
        _timestamp("joined_at", nullable=True),
        _timestamp("ended_at", nullable=True),
        sa.Column("notify", sa.Boolean(), nullable=False, server_default=sa.text("1")),
        _timestamp("updated_at"),
    )
    op.create_table(
        "space_members",
        sa.Column("space_id", sa.String(length=64), sa.ForeignKey("spaces.id", ondelete="CASCADE"), primary_key=True),
        sa.Column("user_id", sa.BigInteger(), primary_key=True, autoincrement=False),
        sa.Column("name", sa.String(length=255), nullable=False),
        sa.Column("username", sa.String(length=64), nullable=True),
        sa.Column("role", sa.String(length=16), nullable=False),
        sa.Column("sign_pub", sa.String(length=128), nullable=False),
        sa.Column("box_pub", sa.String(length=128), nullable=False),
        sa.Column("key_version", sa.Integer(), nullable=False),
        _timestamp("added_at"),
        _timestamp("removed_at", nullable=True),
        _timestamp("left_at", nullable=True),
        sa.Column("verified_fingerprint", sa.String(length=128), nullable=True),
        _timestamp("avatar_checked_at", nullable=True),
    )
    op.create_table(
        "space_invites",
        sa.Column("id", sa.String(length=64), primary_key=True),
        sa.Column("space_id", sa.String(length=64), sa.ForeignKey("spaces.id", ondelete="CASCADE"), nullable=False),
        _timestamp("created_at"),
        _timestamp("expires_at"),
        sa.Column("sync_link", sa.String(length=255), nullable=True),
        sa.Column("files_link", sa.String(length=255), nullable=True),
        sa.Column("state", sa.String(length=16), nullable=False),
        sa.Column("approved_user_id", sa.BigInteger(), nullable=True),
        _timestamp("completed_at", nullable=True),
    )
    op.create_index("ix_space_invites_space_id", "space_invites", ["space_id"])
    op.create_table(
        "space_invite_requests",
        sa.Column(
            "invite_id",
            sa.String(length=64),
            sa.ForeignKey("space_invites.id", ondelete="CASCADE"),
            primary_key=True,
        ),
        sa.Column("user_id", sa.BigInteger(), primary_key=True, autoincrement=False),
        sa.Column("name", sa.String(length=255), nullable=False),
        sa.Column("username", sa.String(length=64), nullable=True),
        sa.Column("is_contact", sa.Boolean(), nullable=False, server_default=sa.text("0")),
        _timestamp("requested_at"),
        sa.Column("state", sa.String(length=16), nullable=False),
    )
    op.create_table(
        "space_joins",
        sa.Column("id", sa.String(length=64), primary_key=True),
        sa.Column("space_id", sa.String(length=64), nullable=False),
        sa.Column("invite_id", sa.String(length=64), nullable=False),
        sa.Column("name", sa.String(length=255), nullable=False),
        sa.Column("color", sa.String(length=16), nullable=True),
        sa.Column("owner_name", sa.String(length=255), nullable=True),
        sa.Column("owner_user_id", sa.BigInteger(), nullable=True),
        sa.Column("state", sa.String(length=24), nullable=False),
        sa.Column("error_code", sa.String(length=64), nullable=True),
        _timestamp("created_at"),
        _timestamp("expires_at"),
        _timestamp("updated_at"),
    )
    op.create_table(
        "space_events",
        _space_pk(),
        sa.Column("user_id", sa.BigInteger(), primary_key=True, autoincrement=False),
        sa.Column("day", sa.String(length=10), primary_key=True),
        sa.Column("kind", sa.String(length=16), primary_key=True),
        sa.Column("count", sa.Integer(), nullable=False, server_default=sa.text("0")),
        _timestamp("last_at"),
        sa.Column("sample_asset_ids", sa.JSON(), nullable=False),
    )
    op.create_table(
        "space_sync_state",
        _space_pk(),
        sa.Column("key", sa.String(length=128), primary_key=True),
        sa.Column("value", sa.Text(), nullable=False),
        _timestamp("updated_at"),
    )

    # A plain string default keeps these adds as `ALTER TABLE ADD COLUMN` (no table copy), so `sync_outbox` keeps
    # AUTOINCREMENT and existing rows read `personal`.
    for table in _SPACE_TABLES:
        with op.batch_alter_table(table) as batch:
            batch.add_column(sa.Column("space_id", sa.String(length=64), nullable=False, server_default=_PERSONAL))
            if table in _AUTHORED_TABLES:
                batch.add_column(sa.Column("added_by_user_id", sa.BigInteger(), nullable=True))
                batch.add_column(sa.Column("deleted_by_user_id", sa.BigInteger(), nullable=True))
        op.create_index(f"ix_{table}_space_id", table, ["space_id"])

    for table in _REKEYED:
        _rebuild(table, scoped=True)

    now = datetime.now(UTC)
    op.bulk_insert(
        _spaces,
        [
            {
                "id": _PERSONAL,
                "kind": "personal",
                "role": "owner",
                "state": "active",
                "notify": True,
                "created_at": now,
                "updated_at": now,
            }
        ],
    )
    op.execute(
        "INSERT INTO space_sync_state (space_id, key, value, updated_at) "
        f"SELECT '{_PERSONAL}', key, value, updated_at FROM sync_state WHERE {_SPACE_SCOPED_WHERE}"
    )
    op.execute(f"DELETE FROM sync_state WHERE {_SPACE_SCOPED_WHERE}")


def downgrade() -> None:
    # The personal space's state is authoritative once 0015 ran; other spaces' rows have no place in 0014.
    op.execute(
        "INSERT OR REPLACE INTO sync_state (key, value, updated_at) "
        f"SELECT key, value, updated_at FROM space_sync_state WHERE space_id = '{_PERSONAL}'"
    )
    for table in _REKEYED:
        _rebuild(table, scoped=False)

    outbox_seq = op.get_bind().execute(sa.text("SELECT seq FROM sqlite_sequence WHERE name = 'sync_outbox'")).scalar()
    for table in reversed(_SPACE_TABLES):
        op.execute(f"DELETE FROM {table} WHERE space_id <> '{_PERSONAL}'")
        op.drop_index(f"ix_{table}_space_id", table_name=table)
        # Batch recreate does not reflect AUTOINCREMENT; restate it so the outbox never reuses a sequence number.
        table_kwargs = {"sqlite_autoincrement": True} if table == "sync_outbox" else {}
        with op.batch_alter_table(table, table_kwargs=table_kwargs) as batch:
            if table in _AUTHORED_TABLES:
                batch.drop_column("deleted_by_user_id")
                batch.drop_column("added_by_user_id")
            batch.drop_column("space_id")
    if outbox_seq is not None:
        # The copy only carries the highest surviving seq; keep the high-water mark of deleted rows too.
        op.execute(
            sa.text("UPDATE sqlite_sequence SET seq = max(seq, :seq) WHERE name = 'sync_outbox'").bindparams(
                seq=int(outbox_seq)
            )
        )
        op.execute(
            sa.text(
                "INSERT INTO sqlite_sequence (name, seq) SELECT 'sync_outbox', :seq "
                "WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'sync_outbox')"
            ).bindparams(seq=int(outbox_seq))
        )

    op.drop_table("space_sync_state")
    op.drop_table("space_events")
    op.drop_table("space_joins")
    op.drop_table("space_invite_requests")
    op.drop_index("ix_space_invites_space_id", table_name="space_invites")
    op.drop_table("space_invites")
    op.drop_table("space_members")
    op.drop_table("spaces")
