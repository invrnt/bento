"""`SpaceSessionPort` over the personal vault session (Stage 32: the only mounted space is `personal`)."""

from __future__ import annotations

from dataclasses import replace

from bento.domain.security import VaultKeyring
from bento.domain.spaces import PERSONAL_SPACE, PERSONAL_SPACE_ID, SpaceInfo, SpaceKind, SpaceNotFoundError
from bento.ports.spaces import SpaceContext
from bento.ports.vault import VaultSessionPort


class SpaceSessions:
    """Mounted spaces of this device. The personal space is the vault session; shared spaces arrive in Stage 34."""

    def __init__(self, vault: VaultSessionPort) -> None:
        self._vault = vault

    @property
    def vault(self) -> VaultSessionPort:
        return self._vault

    async def spaces(self) -> list[SpaceInfo]:
        return [PERSONAL_SPACE]

    async def current(self, space_id: str) -> SpaceContext | None:
        if space_id != PERSONAL_SPACE_ID:
            return None
        context = await self._vault.current()
        return None if context is None else _personal(context)

    async def require(self, space_id: str) -> SpaceContext:
        if space_id != PERSONAL_SPACE_ID:
            raise SpaceNotFoundError(space_id)
        return _personal(await self._vault.require())

    async def update_keyring(self, space_id: str, keyring: VaultKeyring) -> None:
        if space_id != PERSONAL_SPACE_ID:
            raise SpaceNotFoundError(space_id)
        await self._vault.update_keyring(keyring)


def _personal(context: SpaceContext) -> SpaceContext:
    if context.space_id == PERSONAL_SPACE_ID and context.kind == SpaceKind.PERSONAL:
        return context
    return replace(context, space_id=PERSONAL_SPACE_ID, kind=SpaceKind.PERSONAL, member=None)
