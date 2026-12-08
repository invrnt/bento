"""Sync-channel fallback messages (`pair_request`, `pair_offer`, ...): plaintext JSON, parsed leniently."""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from datetime import datetime
from enum import StrEnum
from typing import Any

from bento.application.pairing.codec import (
    _DEVICE_ID,
    _REASON,
    _REQUEST_ID,
    FALLBACK_PROTOCOL_VERSION,
    MAX_FALLBACK_GRANT_BYTES,
    MAX_FALLBACK_MESSAGE_BYTES,
    MAX_OFFERED_DEVICES,
    b64url_decode,
    decode_public_key,
    normalize_device_name,
    parse_platform,
)
from bento.domain.devices import DevicePlatform
from bento.domain.errors import ValidationFailedError


class FallbackKind(StrEnum):
    REQUEST = "pair_request"
    OFFER = "pair_offer"
    REVEAL = "pair_reveal"
    GRANT = "pair_grant"
    REJECT = "pair_reject"


@dataclass(frozen=True, slots=True)
class FallbackRequest:
    request_id: str
    device_id: str
    device_name: str
    platform: DevicePlatform
    public_key: bytes
    commitment: str
    message_id: int
    created_at: datetime


@dataclass(frozen=True, slots=True)
class FallbackMessage:
    kind: FallbackKind
    request_id: str
    message_id: int
    created_at: datetime
    request: FallbackRequest | None = None
    eph_pub: bytes | None = None
    offer_eph_pub: bytes | None = None
    devices_count: int | None = None
    reason: str | None = None
    grant: bytes | None = field(default=None, repr=False)


def parse_fallback_message(text: str, *, message_id: int, created_at: datetime) -> FallbackMessage | None:
    """Parse one plaintext pairing message from the Sync channel; anything malformed is ignored (None)."""
    if len(text) > MAX_FALLBACK_MESSAGE_BYTES:
        return None
    try:
        payload = json.loads(text)
    except (ValueError, RecursionError):
        return None
    if not isinstance(payload, dict) or payload.get("v") != FALLBACK_PROTOCOL_VERSION:
        return None
    try:
        kind = FallbackKind(payload.get("bento"))
    except ValueError:
        return None
    request_id = payload.get("request_id")
    if not isinstance(request_id, str) or _REQUEST_ID.match(request_id) is None:
        return None
    base = {"kind": kind, "request_id": request_id, "message_id": message_id, "created_at": created_at}
    try:
        if kind is FallbackKind.REQUEST:
            device_id = payload.get("device_id")
            commitment = payload.get("commitment")
            if not isinstance(device_id, str) or _DEVICE_ID.match(device_id) is None:
                return None
            if len(b64url_decode(commitment, max_bytes=32)) != 32:
                return None
            assert isinstance(commitment, str)
            request = FallbackRequest(
                request_id=request_id,
                device_id=device_id,
                device_name=normalize_device_name(payload.get("device_name")),
                platform=parse_platform(payload.get("platform")),
                public_key=decode_public_key(payload.get("public_key")),
                commitment=commitment,
                message_id=message_id,
                created_at=created_at,
            )
            return FallbackMessage(**base, request=request)
        if kind in {FallbackKind.OFFER, FallbackKind.REVEAL}:
            offer = payload.get("offer")
            return FallbackMessage(
                **base,
                eph_pub=decode_public_key(payload.get("eph_pub")),
                offer_eph_pub=decode_public_key(offer) if kind is FallbackKind.REVEAL and offer is not None else None,
                devices_count=_devices_count(payload.get("devices")) if kind is FallbackKind.OFFER else None,
            )
        if kind is FallbackKind.GRANT:
            grant = b64url_decode(payload.get("grant"), max_bytes=MAX_FALLBACK_GRANT_BYTES)
            return FallbackMessage(**base, grant=grant) if grant else None
        if kind is FallbackKind.REJECT:
            reason = payload.get("reason")
            return FallbackMessage(**base, reason=reason if isinstance(reason, str) and _REASON.match(reason) else None)
    except ValidationFailedError:
        return None
    return FallbackMessage(**base)


def fallback_payload(kind: FallbackKind, request_id: str, **fields: Any) -> dict[str, Any]:
    return {"bento": kind.value, "v": FALLBACK_PROTOCOL_VERSION, "request_id": request_id, **fields}


def _devices_count(value: object) -> int | None:
    """The host's claimed number of active devices (a hint shown to the guest); anything odd is dropped."""
    if not isinstance(value, int) or isinstance(value, bool) or not 1 <= value <= MAX_OFFERED_DEVICES:
        return None
    return value
