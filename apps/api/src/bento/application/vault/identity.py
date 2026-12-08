"""This device's X25519 identity in the key store."""

from __future__ import annotations

from bento.domain.security import DeviceIdentity
from bento.ports.key_store import DEVICE_IDENTITY, KeyStorePort
from bento.ports.security import VaultCryptoPort


class DeviceIdentityStore:
    """This device's X25519 identity, created on first use and kept in the key store."""

    def __init__(self, key_store: KeyStorePort, crypto: VaultCryptoPort) -> None:
        self._key_store = key_store
        self._crypto = crypto

    async def get(self) -> DeviceIdentity:
        raw = await self._key_store.get(DEVICE_IDENTITY)
        if raw is not None:
            return self._crypto.device_identity_from_bytes(raw)
        identity = self._crypto.generate_device_identity()
        await self._key_store.put(DEVICE_IDENTITY, self._crypto.device_identity_to_bytes(identity))
        # Another process may have won the race; everyone keeps the stored identity.
        stored = await self._key_store.get(DEVICE_IDENTITY)
        return self._crypto.device_identity_from_bytes(stored) if stored is not None else identity

    async def renew(self, previous: DeviceIdentity) -> DeviceIdentity:
        """Replace `previous` with a fresh identity (a removed device joins again under a new id)."""
        raw = await self._key_store.get(DEVICE_IDENTITY)
        if raw is not None:
            stored = self._crypto.device_identity_from_bytes(raw)
            if stored.device_id != previous.device_id:
                return stored  # another process renewed it first
        identity = self._crypto.generate_device_identity()
        await self._key_store.put(DEVICE_IDENTITY, self._crypto.device_identity_to_bytes(identity))
        return identity
