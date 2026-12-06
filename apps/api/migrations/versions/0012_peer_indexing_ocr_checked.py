"""peer indexing: local asset_ocr_checks table

Revision ID: 0012_peer_indexing_ocr_checked
Revises: 0011_photo_backup

Records when OCR completed on this device (even when an image had 0 text blocks) so peer photos without
text are never re-downloaded or re-OCRed across restarts or snapshots. Device-local, never synced.
"""

from __future__ import annotations

import sqlalchemy as sa
from alembic import op

revision = "0012_peer_indexing_ocr_checked"
down_revision = "0011_photo_backup"
branch_labels = None
depends_on = None


def upgrade() -> None:
    op.create_table(
        "asset_ocr_checks",
        sa.Column("asset_id", sa.String(length=64), sa.ForeignKey("assets.id", ondelete="CASCADE"), primary_key=True),
        sa.Column("checked_at", sa.DateTime(timezone=True), nullable=False),
    )


def downgrade() -> None:
    op.drop_table("asset_ocr_checks")
