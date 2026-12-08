"""The encrypted vault of this device: creation, discovery, unlock, recovery kit, keyring and header.

`VaultService` implements `VaultSessionPort`, the seam shared by sync, pairing, storage, and inbox. It keeps
no state that another process could make stale: every call reads the key store and `sync_state` again, so a
vault unlocked by the API is immediately visible to the worker. Only the (network-bound) discovery of vaults in
the account is cached briefly.

Header trust (architecture § Header): a header counts as current only when it is MACed with this device's
current epoch. A removed device keeps older epochs, so an older-epoch header is only ever built upon by
`update_header` one epoch back and with a fresh recovery wrap (its recovery is never carried forward, and its
snapshot pointer only when this process verified that header while its epoch was current). An edited pinned
header reads as absent (the transport refuses it), and published headers never carry a snapshot pointer without
the document digest.

Modules: `contracts` (ports, value types, errors), `constants` (`sync_state` keys, limits), `codec` (pure
helpers), `headers` (header MAC, parsing, recovery unwrap, superseded-header cleanup), `identity`
(`DeviceIdentityStore`), `core` (session state, ports, local keys, discovery, device identity), `recovery`
(header updates and the recovery kit), `service` (`VaultService`: status and vault use cases).
"""

from bento.application.vault.constants import (
    ACCOUNT_RECHECK_SECONDS,
    BOOTSTRAP_PENDING_KEY,
    CREATED_AT_KEY,
    DELETE_CHUNK,
    DISCOVERY_TTL_SECONDS,
    HEADER_CLEANUP_KEY_PREFIX,
    HEADER_SCAN_MAX_PAGES,
    HEADER_SCAN_PAGE,
    KEYRING_REVISION_KEY,
    LAYOUT_KEY,
    LOGGER,
    OTHER_VAULTS_KEY,
    RECOVERY_KIT_CHECK_KEY,
    RECOVERY_KIT_RECHECK_SECONDS,
    RECOVERY_KIT_SAVED_KEY,
    RECOVERY_KIT_WRAP_KEY,
    SESSION_LOST_KEY,
)
from bento.application.vault.contracts import (
    ChangeListener,
    CreatedVault,
    DeviceDescription,
    RecoveryGroupMismatchError,
    StorageBackendPreferencePort,
    SyncSignalPort,
    TelegramPorts,
    TelegramResolver,
    VaultStatePort,
    VaultUsagePort,
)
from bento.application.vault.identity import DeviceIdentityStore
from bento.application.vault.service import VaultService

__all__ = [
    "ACCOUNT_RECHECK_SECONDS",
    "BOOTSTRAP_PENDING_KEY",
    "CREATED_AT_KEY",
    "DELETE_CHUNK",
    "DISCOVERY_TTL_SECONDS",
    "HEADER_CLEANUP_KEY_PREFIX",
    "HEADER_SCAN_MAX_PAGES",
    "HEADER_SCAN_PAGE",
    "KEYRING_REVISION_KEY",
    "LAYOUT_KEY",
    "LOGGER",
    "OTHER_VAULTS_KEY",
    "RECOVERY_KIT_CHECK_KEY",
    "RECOVERY_KIT_RECHECK_SECONDS",
    "RECOVERY_KIT_SAVED_KEY",
    "RECOVERY_KIT_WRAP_KEY",
    "SESSION_LOST_KEY",
    "ChangeListener",
    "CreatedVault",
    "DeviceDescription",
    "DeviceIdentityStore",
    "RecoveryGroupMismatchError",
    "StorageBackendPreferencePort",
    "SyncSignalPort",
    "TelegramPorts",
    "TelegramResolver",
    "VaultService",
    "VaultStatePort",
    "VaultUsagePort",
]
