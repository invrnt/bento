"""Pairing error codes, protocol limits and the encoding/validation helpers shared by both transports."""

from __future__ import annotations

import base64
import binascii
import re
import secrets
import unicodedata

from bento.domain.devices import DevicePlatform
from bento.domain.errors import ValidationFailedError
from bento.domain.pairing import CROCKFORD_ALPHABET, PairingCode, PairingError

PAIRING_TTL_SECONDS = 600.0
FALLBACK_REQUEST_TTL_SECONDS = 900.0
MAX_DEVICE_NAME_CHARS = 64
MAX_LOGIN_TOKEN_BYTES = 512
MAX_SEALED_KEYRING_BYTES = 48 * 1024
MAX_FALLBACK_GRANT_BYTES = MAX_SEALED_KEYRING_BYTES + 28
"""A fallback grant is `nonce 12B || AES-256-GCM(sealed keyring) || tag 16B`."""
MAX_FALLBACK_MESSAGE_BYTES = 64 * 1024
MAX_FALLBACK_TEXT_CHARS = 3500
"""Longer fallback messages are posted as `.bpair` documents instead of text (Telegram allows 4096)."""
FALLBACK_PROTOCOL_VERSION = 1
MAX_PENDING_GRANTS = 16
"""Grants a Sync-channel guest keeps, unopened, until the user confirms the emojis."""
MAX_OFFERED_DEVICES = 1000

_DEVICE_ID = re.compile(r"^dev_[0-9A-Za-z_]{1,64}$")
_VAULT_ID = re.compile(r"^vlt_[0-9A-Za-z_-]{1,64}$")
_REQUEST_ID = re.compile(r"^[0-9A-Za-z_-]{16,64}$")
_REASON = re.compile(r"^[a-z0-9_]{1,64}$")
DEVICE_REMOVED_REASON = "device_removed"
"""`reason` of a `rejected` frame or `pair_reject` sent to a guest whose device id was removed."""
_B64URL = re.compile(r"^[A-Za-z0-9_-]*={0,2}$")
_MAX_CHANNEL_ID = 1 << 62

_ERROR_MESSAGES: dict[str, str] = {
    "pairing_code_mismatch": "The pairing code does not match on both devices",
    "pairing_peer_left": "The other device left the pairing",
    "pairing_timeout": "The other device did not answer in time",
    "pairing_expired": "The pairing code expired",
    "pairing_room_not_found": "No device is waiting for this code",
    "pairing_room_full": "This pairing code was already used",
    "pairing_relay_unavailable": "The pairing relay is unreachable",
    "pairing_rate_limited": "Too many pairing attempts; wait a minute",
    "pairing_protocol": "The other device sent an invalid pairing message",
    "pairing_grant_invalid": "The vault access sent by the other device is invalid",
    "pairing_commitment_mismatch": "The new device's keys do not match its request",
    "pairing_request_taken": "Another device answered this request",
    "pairing_vault_ambiguous": "This Telegram account has several Bento vaults; pair with a code or the recovery code",
    "pairing_device_removed": "This device was removed from the vault; it must join again with a new identity",
    "pairing_request_expired": "The pairing request expired",
    "pairing_internal": "Pairing failed unexpectedly",
}
_RELAY_OUTDATED_MESSAGE = "The pairing relay does not support showing the code on the new device yet"
"""`pairing_relay_unavailable` with `details.reason = "relay_outdated"`: the relay ignores `mode=open` for guests."""


def pairing_error(code: str) -> PairingError:
    return PairingError(code, _ERROR_MESSAGES.get(code, "Pairing failed"))


# Encoding helpers ---------------------------------------------------------------------------------


def b64url_decode(value: object, *, max_bytes: int) -> bytes:
    """Strict URL-safe base64 (optional padding). Raises `ValidationFailedError`."""
    if not isinstance(value, str) or len(value) > (max_bytes * 4) // 3 + 4 or _B64URL.match(value) is None:
        raise ValidationFailedError("Invalid base64url value")
    body = value.rstrip("=")
    if len(body) % 4 == 1:
        raise ValidationFailedError("Invalid base64url value")
    try:
        decoded = base64.urlsafe_b64decode(body + "=" * (-len(body) % 4))
    except (binascii.Error, ValueError):
        raise ValidationFailedError("Invalid base64url value") from None
    if len(decoded) > max_bytes:
        raise ValidationFailedError("Value is too large")
    return decoded


def decode_public_key(value: object) -> bytes:
    """A device's X25519 public key as stored in `Device.public_key` (unpadded base64url of 32 bytes)."""
    key = b64url_decode(value, max_bytes=32)
    if len(key) != 32:
        raise ValidationFailedError("Device public keys are 32 bytes")
    return key


def generate_pairing_code() -> PairingCode:
    """Random nameplate (20 bits) and SPAKE2 secret (40 bits) from the unambiguous Crockford alphabet."""
    return PairingCode(
        nameplate="".join(secrets.choice(CROCKFORD_ALPHABET) for _ in range(4)),
        secret="".join(secrets.choice(CROCKFORD_ALPHABET) for _ in range(8)),
    )


def normalize_device_name(value: object) -> str:
    """Trimmed, single-spaced, 1..64 characters, without control or format characters."""
    if not isinstance(value, str):
        raise ValidationFailedError("Device name must be text")
    name = " ".join(value.split())
    if not name or len(name) > MAX_DEVICE_NAME_CHARS:
        raise ValidationFailedError("Device name must have 1 to 64 characters", {"max_length": MAX_DEVICE_NAME_CHARS})
    if any(unicodedata.category(char) in {"Cc", "Cf", "Cs", "Co", "Cn"} for char in name):
        raise ValidationFailedError("Device name contains invalid characters")
    return name


def parse_platform(value: object) -> DevicePlatform:
    try:
        return DevicePlatform(value)
    except ValueError:
        return DevicePlatform.OTHER
