"""encrypted thumbnail packs (.tpack) tables

Revision ID: 0013_thumbnail_packs
Revises: 0012_peer_indexing_ocr_checked
Create Date: 2026-12-06
"""

from __future__ import annotations

import sqlalchemy as sa
from alembic import op

revision = "0013_thumbnail_packs"
down_revision = "0012_peer_indexing_ocr_checked"
branch_labels = None
depends_on = None


def upgrade() -> None:
    op.create_table(
        "thumbnail_packs",
        sa.Column("id", sa.String(64), primary_key=True),
        sa.Column("blob_ref_id", sa.String(128), sa.ForeignKey("blob_refs.id", ondelete="SET NULL"), nullable=True),
        sa.Column("min_taken_local", sa.String(32), nullable=True),
        sa.Column("max_taken_local", sa.String(32), nullable=True),
        sa.Column("entry_count", sa.Integer(), nullable=False, server_default=sa.text("0")),
        sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
        sa.Column("deleted_at", sa.DateTime(timezone=True), nullable=True),
    )
    op.create_index("ix_thumbnail_packs_max_taken_local", "thumbnail_packs", ["max_taken_local"])

    op.create_table(
        "thumbnail_pack_entries",
        sa.Column(
            "pack_id",
            sa.String(64),
            sa.ForeignKey("thumbnail_packs.id", ondelete="CASCADE"),
            primary_key=True,
        ),
        sa.Column("asset_id", sa.String(64), primary_key=True),
        sa.Column("width", sa.Integer(), nullable=True),
        sa.Column("height", sa.Integer(), nullable=True),
        sa.Column("format", sa.String(16), nullable=True),
        sa.Column("payload_offset", sa.Integer(), nullable=True),
        sa.Column("byte_offset", sa.Integer(), nullable=True),
        sa.Column("byte_length", sa.Integer(), nullable=True),
    )
    op.create_index("ix_thumbnail_pack_entries_asset_id", "thumbnail_pack_entries", ["asset_id"])


def downgrade() -> None:
    op.drop_index("ix_thumbnail_pack_entries_asset_id", table_name="thumbnail_pack_entries")
    op.drop_table("thumbnail_pack_entries")
    op.drop_index("ix_thumbnail_packs_max_taken_local", table_name="thumbnail_packs")
    op.drop_table("thumbnail_packs")
