"""`sync_state` keys owned by the sync engine."""

from __future__ import annotations

LAST_HLC = "last_hlc"
"""Last hybrid logical clock issued or observed by this device (`Hlc.format()`)."""
CAPTURE = "capture"
"""`{"vault_id", "device_id"}` once the vault is ready on this device; change capture is off without it."""
INITIAL_PUBLISH = "initial_publish"
"""Vault id whose full-state publish already ran on this device."""
CURSOR = "last_applied_message_id"
"""Highest Sync channel message id processed (applied, skipped, or rejected)."""
EPOCH_FLOOR = "epoch_floor"
"""`{"epoch", "message_id"}`: envelopes sealed below `epoch` and posted after `message_id` are rejected."""
REMOVED_DEVICES = "removed_device_ids"
"""Sorted device ids listed as removed by an accepted keys message; their grants are rejected from then on."""
LAST_PUSH_AT = "last_push_at"
LAST_PULL_AT = "last_pull_at"
OPS_SINCE_SNAPSHOT = "ops_since_snapshot"
LAST_SNAPSHOT_AT = "last_snapshot_at"
BOOTSTRAP = "bootstrap"
"""`{"done", "total"}` while this device bootstraps; removed once it reaches the tip."""
LOOP = "loop"
"""`{"state", "waiting_until", "error", "updated_at"}` written by the worker's sync loop."""
SYNC_REQUESTED_AT = "sync_requested_at"
"""Cross-process "sync now" marker written by the API and consumed by the worker loop."""
SNAPSHOT_REQUESTED_AT = "snapshot_requested_at"
"""Marker from the `sync_snapshot` job: create a snapshot on the next caught-up cycle."""
LAST_NOTICE = "last_notice"
"""Latest local merge notice (folder moved to the root after a cycle or a purged parent)."""
PENDING_INDEX_PREFIX = "pending_index:"
"""Search index writes accepted by an applied batch and not yet written (crash recovery)."""
SKIPPED_MESSAGES = "skipped_messages"
"""Count of Sync messages passed over as permanently invalid (too large, malformed, unauthenticated, below floor)."""
LAST_SKIPPED = "last_skipped"
"""`{"message_id", "kind", "reason", "at"}` of the latest skipped Sync message."""
SKIPPED_OPS = "skipped_ops"
"""Count of remote ops dropped because their clock ran ahead of the message date or the local clock."""
DEVICE_REMOVED = "device_removed"
"""`{"device_id", "epoch", "message_id", "by", "at"}` once an authenticated keys message rotated the vault keys
without this device (or listed it as removed). The vault reports `locked` (`reason: device_removed`), sync is
paused, and re-joining installs a fresh device identity."""
OWN_BATCHES = "own_batch_message_ids"
"""Message ids of batches this device posted and has not pulled yet (re-published if they land below the floor)."""
CLOCK_SKEW = "clock_skew"
"""`{"skew_ms", "message_id", "at"}` while this device's wall clock is more than 5 minutes ahead of Telegram's
(`skew_ms > 0`, peers drop its ops) or behind it (`skew_ms < 0`, it drops peers' ops)."""

VAULT_SCOPED_KEYS = (
    INITIAL_PUBLISH,
    CURSOR,
    EPOCH_FLOOR,
    REMOVED_DEVICES,
    LAST_PUSH_AT,
    LAST_PULL_AT,
    OPS_SINCE_SNAPSHOT,
    LAST_SNAPSHOT_AT,
    BOOTSTRAP,
    SNAPSHOT_REQUESTED_AT,
    SKIPPED_MESSAGES,
    LAST_SKIPPED,
    SKIPPED_OPS,
    OWN_BATCHES,
)
"""Keys reset when this device is attached to a different vault."""

SPACE_SCOPED_KEYS = frozenset((*VAULT_SCOPED_KEYS, LOOP))
"""Keys stored per space in `space_sync_state` (migration 0015): the vault-scoped engine keys and the loop state
(one sync loop per mounted space)."""
SPACE_SCOPED_PREFIXES = ("vault.", "inbox.cursor.")
"""Vault session keys (`vault.layout`, `vault.created_at`, `vault.keyring_revision`, the recovery kit marks,
`vault.header_cleanup_after.<vault_id>`, ...) and the per-vault Inbox cursors belong to the personal space."""


def is_space_scoped(key: str) -> bool:
    """Whether `key` lives in `space_sync_state` (per space) rather than in the device-wide `sync_state`.

    Device-wide keys stay in `sync_state`: the device HLC, `capture` (the personal space's attach marker), the
    removed-device mark, clock skew, merge notices, the "sync now" marker, pending index journals, and the backup,
    flood wait, worker failure and activity keys of other modules.
    """
    return key in SPACE_SCOPED_KEYS or key.startswith(SPACE_SCOPED_PREFIXES)
