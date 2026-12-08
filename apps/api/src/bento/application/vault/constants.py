"""`sync_state` keys owned by the vault session, cache lifetimes, and scan limits."""

from __future__ import annotations

import logging

LAYOUT_KEY = "vault.layout"
CREATED_AT_KEY = "vault.created_at"
OTHER_VAULTS_KEY = "vault.other_vaults"
RECOVERY_KIT_SAVED_KEY = "vault.recovery_kit_saved"
RECOVERY_KIT_CHECK_KEY = "vault.recovery_kit_check"
RECOVERY_KIT_WRAP_KEY = "vault.recovery_kit_wrap"
"""Nonce of the recovery wrap whose code this device showed, so a confirmation never marks a newer code."""
HEADER_CLEANUP_KEY_PREFIX = "vault.header_cleanup_after."
"""Sync message id below which superseded headers of the vault were already deleted by this device."""
BOOTSTRAP_PENDING_KEY = "vault.bootstrap_pending"
"""ISO time of an `install()` the sync engine has not pulled after yet (`"0"` once it has)."""
SESSION_LOST_KEY = "vault.session_lost_at"
"""When this device was first seen signed out of a vault it belongs to (cleared by the first pull afterwards)."""
KEYRING_REVISION_KEY = "vault.keyring_revision"
"""Changes with every keyring write, so other processes drop their cached context."""

DISCOVERY_TTL_SECONDS = 30.0
ACCOUNT_RECHECK_SECONDS = 30.0
RECOVERY_KIT_RECHECK_SECONDS = 30.0
HEADER_SCAN_PAGE = 100
HEADER_SCAN_MAX_PAGES = 50
"""A first cleanup on a long Sync channel is spread over several header updates (the cursor keeps progress)."""
DELETE_CHUNK = 100
LOGGER = logging.getLogger("bento.vault")
