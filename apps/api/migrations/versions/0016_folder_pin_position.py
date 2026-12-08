"""pinned folders (folders.pin_position)

Revision ID: 0016_folder_pin_position
Revises: 0015_spaces

`pin_position` is NULL for folders that are not pinned; pinned folders sort ascending by it (fractional
positions, so reordering writes one row). Device-local for now: it joins the synced folder fields once every
supported release drops unknown sync fields (`docs/architecture/telegram-first.md` § Operations).
"""

from __future__ import annotations

import sqlalchemy as sa
from alembic import op

revision = "0016_folder_pin_position"
down_revision = "0015_spaces"
branch_labels = None
depends_on = None


def upgrade() -> None:
    with op.batch_alter_table("folders") as batch:
        batch.add_column(sa.Column("pin_position", sa.Float(), nullable=True))
    op.create_index("ix_folders_pin_position", "folders", ["pin_position"])


def downgrade() -> None:
    op.drop_index("ix_folders_pin_position", table_name="folders")
    with op.batch_alter_table("folders") as batch:
        batch.drop_column("pin_position")
