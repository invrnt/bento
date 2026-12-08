"""Space-scoped sessions (contract `api/shared-spaces-contract.md` § 10).

`SpaceContext` replaces `VaultContext` (which stays as an alias): the unlocked state of one mounted space. Stage 32
mounts only the personal space; `install`, `update_member_keys` and `unmount` arrive with shared spaces.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Protocol

from bento.domain.account import TelegramAccount
from bento.domain.security import DeviceIdentity, VaultKeyring
from bento.domain.spaces import PERSONAL_SPACE_ID, SpaceInfo, SpaceKind
from bento.domain.vault import VaultLayout


@dataclass(frozen=True, slots=True)
class SpaceContext:
    layout: VaultLayout
    keyring: VaultKeyring
    device: DeviceIdentity
    account: TelegramAccount
    space_id: str = PERSONAL_SPACE_ID
    kind: SpaceKind = SpaceKind.PERSONAL
    member: object | None = None
    """The member signer and registry reader of a shared space (Stage 34); None for the personal space."""


class SpaceSessionPort(Protocol):
    """Mounted spaces of this device. The personal space is `VaultSessionPort` seen through this port."""

    async def spaces(self) -> list[SpaceInfo]:
        """Mounted spaces, personal first."""
        ...

    async def current(self, space_id: str) -> SpaceContext | None:
        """None when that space is not mounted or not unlocked (for `personal`: local-only, signed out, locked)."""
        ...

    async def require(self, space_id: str) -> SpaceContext:
        """Raises `SpaceNotFoundError` for an unknown space; the personal space raises what `VaultSessionPort`
        raises (`VaultLockedError`, `VaultNotFoundError`, `TelegramAccountError`)."""
        ...

    async def update_keyring(self, space_id: str, keyring: VaultKeyring) -> None: ...
