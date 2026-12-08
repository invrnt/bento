"""Vault header trust: parsing, MAC verification and signing, recovery unwrap, and cleanup of superseded headers."""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import replace

from bento.application.vault.constants import (
    DELETE_CHUNK,
    HEADER_CLEANUP_KEY_PREFIX,
    HEADER_SCAN_MAX_PAGES,
    HEADER_SCAN_PAGE,
    LOGGER,
)
from bento.application.vault.contracts import VaultStatePort
from bento.domain.errors import DomainError, IntegrityError, RecoveryCodeInvalidError, ValidationFailedError
from bento.domain.security import VaultKeyring
from bento.domain.sync import SyncMessageKind
from bento.domain.vault import VaultHeader, VaultLayout
from bento.ports.security import VaultCryptoPort
from bento.ports.telegram import VaultTransportPort


def parse_header(text: str | None) -> VaultHeader | None:
    if text is None:
        return None
    try:
        return VaultHeader.from_json(text)
    except ValidationFailedError:
        return None


def sort_key(header: VaultHeader) -> float:
    try:
        return header.created_at.timestamp()
    except (OverflowError, OSError, ValueError):
        return float("-inf")


def verify_header(crypto: VaultCryptoPort, keyring: VaultKeyring, header: VaultHeader) -> bool:
    if header.current_epoch not in keyring.keys:
        return False
    scoped = VaultKeyring(vault_id=keyring.vault_id, current_epoch=header.current_epoch, keys=keyring.keys)
    return crypto.verify_header_mac(scoped, header.canonical_unsigned_bytes(), header.mac)


def sign_header(crypto: VaultCryptoPort, header: VaultHeader, keyring: VaultKeyring) -> VaultHeader:
    unsigned = replace(header, current_epoch=keyring.current_epoch, mac=None)
    return replace(unsigned, mac=crypto.header_mac(keyring, unsigned.canonical_unsigned_bytes()))


async def pinned_header(
    crypto: VaultCryptoPort, transport: VaultTransportPort, layout: VaultLayout, keyring: VaultKeyring
) -> VaultHeader | None:
    """The pinned header MACed with any epoch this device holds (callers decide which epochs they accept)."""
    header = parse_header(await transport.read_header_text(layout))
    if header is None or header.vault_id != layout.vault_id or header.layout != layout:
        return None
    return header if verify_header(crypto, keyring, header) else None


def unwrap_any(
    crypto: VaultCryptoPort,
    candidates: Iterable[tuple[VaultLayout | None, VaultHeader | None]],
    code: str,
) -> tuple[VaultLayout, VaultHeader, VaultKeyring]:
    """The candidate whose recovery wrap this code opens and whose MAC the unwrapped keyring verifies at its own
    current epoch; that, not the unauthenticated `created_at`, is what identifies the vault."""
    failure: DomainError = RecoveryCodeInvalidError()
    for layout, header in candidates:
        if layout is None or header is None:
            continue
        try:
            keyring = crypto.unwrap_with_recovery(header.recovery, code, vault_id=header.vault_id)
        except (RecoveryCodeInvalidError, IntegrityError, ValidationFailedError) as exc:
            failure = exc
            continue
        if header.current_epoch != keyring.current_epoch or not verify_header(crypto, keyring, header):
            failure = IntegrityError("vault_header")
            continue
        return layout, header, keyring
    raise failure


async def delete_superseded_headers(
    state: VaultStatePort, transport: VaultTransportPort, layout: VaultLayout, current_message_id: int
) -> None:
    """Best effort: older headers carry the keyring wrapped by older recovery codes, so they must not linger.

    Scans the Sync channel from where this device's last cleanup stopped and deletes every header posted before
    `current_message_id`; the current header and anything newer (another device's) are never touched.
    """
    cursor_key = HEADER_CLEANUP_KEY_PREFIX + layout.vault_id
    cursor = int(await state.get_value(cursor_key) or 0)
    scanned_through = current_message_id - 1
    stale: list[int] = []
    try:
        for _ in range(HEADER_SCAN_MAX_PAGES):
            refs = await transport.list_sync_messages(layout, after_message_id=cursor, limit=HEADER_SCAN_PAGE)
            stale.extend(
                ref.message_id
                for ref in refs
                if ref.kind == SyncMessageKind.HEADER and ref.message_id < current_message_id
            )
            if len(refs) < HEADER_SCAN_PAGE or refs[-1].message_id >= current_message_id:
                break
            cursor = refs[-1].message_id
        else:
            scanned_through = cursor
        for offset in range(0, len(stale), DELETE_CHUNK):
            await transport.delete_sync_messages(layout, tuple(stale[offset : offset + DELETE_CHUNK]))
    except DomainError as exc:
        LOGGER.warning("Could not delete %s superseded vault header(s): %s", len(stale), exc.code)
        return
    except Exception as exc:  # noqa: BLE001 - the new header is already published; cleanup retries next time
        LOGGER.warning("Could not delete %s superseded vault header(s): %s", len(stale), exc.__class__.__name__)
        return
    if stale:
        LOGGER.info("Deleted %s superseded vault header(s)", len(stale))
    # The current header stays above the cursor, so the next update finds and deletes it.
    await state.set_value(cursor_key, str(scanned_through))
