"""Relay application messages: what each SPAKE2 side may send, and their strict parsers."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from typing import Any

from bento.application.pairing.codec import (
    _DEVICE_ID,
    _MAX_CHANNEL_ID,
    _REASON,
    _VAULT_ID,
    MAX_LOGIN_TOKEN_BYTES,
    MAX_SEALED_KEYRING_BYTES,
    b64url_decode,
    decode_public_key,
    normalize_device_name,
    pairing_error,
    parse_platform,
)
from bento.domain.devices import DevicePlatform
from bento.domain.errors import ValidationFailedError
from bento.domain.pairing import PairingRole
from bento.domain.security import DeviceIdentity
from bento.domain.sync_codec import b64url_encode
from bento.domain.vault import VaultLayout


class MessageType(StrEnum):
    JOIN_REQUEST = "join_request"
    LOGIN_TOKEN = "login_token"
    TELEGRAM_READY = "telegram_ready"
    DONE = "done"
    NEED_LOGIN_TOKEN = "need_login_token"
    TELEGRAM_LOGIN_FAILED = "telegram_login_failed"
    VAULT_GRANT = "vault_grant"
    REJECTED = "rejected"


_SENT_BY: dict[PairingRole, frozenset[MessageType]] = {
    PairingRole.GUEST: frozenset(
        {MessageType.JOIN_REQUEST, MessageType.LOGIN_TOKEN, MessageType.TELEGRAM_READY, MessageType.DONE}
    ),
    PairingRole.HOST: frozenset(
        {
            MessageType.NEED_LOGIN_TOKEN,
            MessageType.TELEGRAM_LOGIN_FAILED,
            MessageType.VAULT_GRANT,
            MessageType.REJECTED,
        }
    ),
}


@dataclass(frozen=True, slots=True)
class JoinRequest:
    device_id: str
    device_name: str
    platform: DevicePlatform
    public_key: bytes
    app_version: str
    telegram_authorized: bool
    login_token: bytes | None = field(default=None, repr=False)


@dataclass(frozen=True, slots=True)
class VaultGrant:
    layout: VaultLayout
    sealed_keyring: bytes = field(repr=False)


@dataclass(frozen=True, slots=True)
class PeerMessage:
    type: MessageType
    join: JoinRequest | None = None
    login_token: bytes | None = field(default=None, repr=False)
    grant: VaultGrant | None = None
    reason: str | None = None


def parse_peer_message(payload: Mapping[str, Any], *, sender: PairingRole) -> PeerMessage:
    """Validate a decrypted application message from `sender`. Raises `PairingError('pairing_protocol')`."""
    try:
        message_type = MessageType(payload.get("type"))
    except (ValueError, AttributeError):
        raise pairing_error("pairing_protocol") from None
    if message_type not in _SENT_BY[sender]:
        raise pairing_error("pairing_protocol")
    try:
        if message_type is MessageType.JOIN_REQUEST:
            return PeerMessage(message_type, join=_parse_join_request(payload))
        if message_type is MessageType.LOGIN_TOKEN:
            return PeerMessage(message_type, login_token=_login_token(payload.get("login_token_b64")))
        if message_type is MessageType.VAULT_GRANT:
            return PeerMessage(message_type, grant=_parse_grant(payload))
        if message_type is MessageType.TELEGRAM_LOGIN_FAILED:
            reason = payload.get("reason")
            return PeerMessage(
                message_type, reason=reason if isinstance(reason, str) and _REASON.match(reason) else "unknown"
            )
        if message_type is MessageType.REJECTED:
            reason = payload.get("reason")
            return PeerMessage(
                message_type, reason=reason if isinstance(reason, str) and _REASON.match(reason) else None
            )
    except ValidationFailedError:
        raise pairing_error("pairing_protocol") from None
    return PeerMessage(message_type)


def join_request_message(
    identity: DeviceIdentity, *, name: str, platform: DevicePlatform, app_version: str, login_token: bytes | None
) -> dict[str, Any]:
    telegram: dict[str, Any] = {"authorized": login_token is None}
    if login_token is not None:
        telegram["login_token_b64"] = b64url_encode(login_token)
    return {
        "type": MessageType.JOIN_REQUEST.value,
        "device_id": identity.device_id,
        "device_name": name,
        "platform": platform.value,
        "public_key": b64url_encode(identity.public_key),
        "app_version": app_version,
        "telegram": telegram,
    }


def vault_grant_message(layout: VaultLayout, sealed_keyring: bytes) -> dict[str, Any]:
    return {
        "type": MessageType.VAULT_GRANT.value,
        "vault_id": layout.vault_id,
        "layout": {"files": layout.files_channel_id, "sync": layout.sync_channel_id, "inbox": layout.inbox_channel_id},
        "sealed_keyring": b64url_encode(sealed_keyring),
    }


def _parse_join_request(payload: Mapping[str, Any]) -> JoinRequest:
    device_id = payload.get("device_id")
    if not isinstance(device_id, str) or _DEVICE_ID.match(device_id) is None:
        raise ValidationFailedError("invalid device id")
    app_version = payload.get("app_version", "")
    if not isinstance(app_version, str) or len(app_version) > 32 or not app_version.isprintable():
        raise ValidationFailedError("invalid app version")
    telegram = payload.get("telegram")
    if not isinstance(telegram, Mapping) or not isinstance(telegram.get("authorized"), bool):
        raise ValidationFailedError("invalid telegram state")
    authorized = bool(telegram["authorized"])
    token = None if authorized else _login_token(telegram.get("login_token_b64"))
    return JoinRequest(
        device_id=device_id,
        device_name=normalize_device_name(payload.get("device_name")),
        platform=parse_platform(payload.get("platform")),
        public_key=decode_public_key(payload.get("public_key")),
        app_version=app_version,
        telegram_authorized=authorized,
        login_token=token,
    )


def _login_token(value: object) -> bytes:
    token = b64url_decode(value, max_bytes=MAX_LOGIN_TOKEN_BYTES)
    if not token:
        raise ValidationFailedError("empty login token")
    return token


def _parse_grant(payload: Mapping[str, Any]) -> VaultGrant:
    vault_id = payload.get("vault_id")
    layout = payload.get("layout")
    if not isinstance(vault_id, str) or _VAULT_ID.match(vault_id) is None or not isinstance(layout, Mapping):
        raise ValidationFailedError("invalid vault grant")
    sealed = b64url_decode(payload.get("sealed_keyring"), max_bytes=MAX_SEALED_KEYRING_BYTES)
    return VaultGrant(
        layout=VaultLayout(
            vault_id=vault_id,
            files_channel_id=_channel_id(layout.get("files")),
            sync_channel_id=_channel_id(layout.get("sync")),
            inbox_channel_id=_channel_id(layout.get("inbox")),
        ),
        sealed_keyring=sealed,
    )


def _channel_id(value: object) -> int:
    if not isinstance(value, int) or isinstance(value, bool) or value == 0 or abs(value) >= _MAX_CHANNEL_ID:
        raise ValidationFailedError("invalid channel id")
    return value
