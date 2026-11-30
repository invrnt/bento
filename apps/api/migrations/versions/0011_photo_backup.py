"""photo backup: capture-time and media columns, asset sources, backup source options

Revision ID: 0011_photo_backup
Revises: 0010_text_extraction_backfill

`assets` gains the resolved capture time (`taken_local` is the naive local wall time used as the timeline sort
key, with `taken_offset_min` and `taken_source`), media facts (dimensions, duration, GPS, camera, subtype,
Motion Photo length, ThumbHash) and the person's choices (`placement`, `rotation`, `replaced_by`); all synced.
The timeline index replaces `ix_assets_taken_at`. `asset_sources` records where each asset came from per device
(synced). `backup_sources` gains `since_ms`, `bucket_kind`, `one_shot`; `backup_seen_buckets` and
`media_store_cursor` are device-local backup state. No backfill: existing rows keep NULL capture fields
(`execution/photo-backup-program.md`, D2).
"""

from __future__ import annotations

from typing import Any

import sqlalchemy as sa
from alembic import op

revision = "0011_photo_backup"
down_revision = "0010_text_extraction_backfill"
branch_labels = None
depends_on = None


def _asset_columns() -> list[sa.Column[Any]]:
    return [
        sa.Column("taken_offset_min", sa.Integer(), nullable=True),
        sa.Column("taken_local", sa.String(length=26), nullable=True),
        sa.Column("taken_source", sa.String(length=24), nullable=True),
        sa.Column("width", sa.Integer(), nullable=True),
        sa.Column("height", sa.Integer(), nullable=True),
        sa.Column("duration_ms", sa.Integer(), nullable=True),
        sa.Column("gps_lat", sa.Float(), nullable=True),
        sa.Column("gps_lon", sa.Float(), nullable=True),
        sa.Column("camera_make", sa.String(length=128), nullable=True),
        sa.Column("camera_model", sa.String(length=128), nullable=True),
        sa.Column("media_subtype", sa.String(length=24), nullable=True),
        sa.Column("motion_video_bytes", sa.BigInteger(), nullable=True),
        sa.Column("thumbhash", sa.String(length=64), nullable=True),
        sa.Column("placement", sa.String(length=8), nullable=False, server_default="auto"),
        sa.Column("rotation", sa.Integer(), nullable=False, server_default=sa.text("0")),
        sa.Column("replaced_by", sa.String(length=64), nullable=True),
    ]


def upgrade() -> None:
    with op.batch_alter_table("assets") as batch:
        for column in _asset_columns():
            batch.add_column(column)
    op.drop_index("ix_assets_taken_at", table_name="assets")
    op.create_index("ix_assets_timeline", "assets", ["mode", "deleted_at", "taken_local", "id"])
    op.create_index("ix_assets_subtype", "assets", ["media_subtype"])

    op.create_table(
        "asset_sources",
        sa.Column("asset_id", sa.String(length=64), sa.ForeignKey("assets.id", ondelete="CASCADE"), nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("kind", sa.String(length=24), nullable=False),
        sa.Column("label", sa.String(length=255), nullable=False, server_default=""),
        sa.Column("bucket_kind", sa.String(length=24), nullable=True),
        sa.Column("added_at", sa.DateTime(timezone=True), nullable=False),
        sa.PrimaryKeyConstraint("asset_id", "device_id", "kind", "label"),
    )
    op.create_index("ix_asset_sources_device_id", "asset_sources", ["device_id"])

    with op.batch_alter_table("backup_sources") as batch:
        batch.add_column(sa.Column("since_ms", sa.BigInteger(), nullable=True))
        batch.add_column(sa.Column("bucket_kind", sa.String(length=24), nullable=True))
        batch.add_column(sa.Column("one_shot", sa.Boolean(), nullable=False, server_default=sa.text("0")))
    op.create_table(
        "backup_seen_buckets",
        sa.Column("bucket_id", sa.String(length=64), primary_key=True),
        sa.Column("first_seen_at", sa.DateTime(timezone=True), nullable=True),
        sa.Column("acknowledged", sa.Boolean(), nullable=False, server_default=sa.text("0")),
    )
    op.create_table(
        "media_store_cursor",
        sa.Column("volume", sa.String(length=64), primary_key=True),
        sa.Column("generation", sa.BigInteger(), nullable=False),
        sa.Column("updated_at", sa.DateTime(timezone=True), nullable=True),
    )


def downgrade() -> None:
    op.drop_table("media_store_cursor")
    op.drop_table("backup_seen_buckets")
    with op.batch_alter_table("backup_sources") as batch:
        batch.drop_column("one_shot")
        batch.drop_column("bucket_kind")
        batch.drop_column("since_ms")
    op.drop_index("ix_asset_sources_device_id", table_name="asset_sources")
    op.drop_table("asset_sources")
    op.drop_index("ix_assets_subtype", table_name="assets")
    op.drop_index("ix_assets_timeline", table_name="assets")
    op.create_index("ix_assets_taken_at", "assets", ["taken_at"])
    with op.batch_alter_table("assets") as batch:
        for column in reversed(_asset_columns()):
            batch.drop_column(column.name)
