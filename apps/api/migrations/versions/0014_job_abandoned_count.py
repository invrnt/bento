"""jobs.abandoned: runs cut short by a dead worker

Revision ID: 0014_job_abandoned_count
Revises: 0013_thumbnail_packs

A job left `running` by a worker that died (OOM, native crash, the OS killing the process) is requeued at the next
start without spending an attempt. `abandoned` counts those recoveries so a job that keeps killing the worker fails
after `MAX_ABANDONED_RUNS` instead of stalling the queue forever. Clean stops do not count.
"""

from __future__ import annotations

import sqlalchemy as sa
from alembic import op

revision = "0014_job_abandoned_count"
down_revision = "0013_thumbnail_packs"
branch_labels = None
depends_on = None


def upgrade() -> None:
    with op.batch_alter_table("jobs") as batch:
        batch.add_column(sa.Column("abandoned", sa.Integer(), nullable=False, server_default=sa.text("0")))


def downgrade() -> None:
    with op.batch_alter_table("jobs") as batch:
        batch.drop_column("abandoned")
