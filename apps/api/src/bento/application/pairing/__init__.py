"""Device pairing (`docs/architecture/telegram-first.md` § Pairing Protocol).

Two transports share one session model and state machine (`domain.pairing`):

- **relay** — SPAKE2 + key confirmation + AES-GCM application messages through the pairing relay.
  The host shows a code and the guest types or scans it (`host`/`join`), or the reverse: the new device
  shows a code and an existing device scans it (`show_code`/`add_device`). SPAKE2 roles never change.
- **telegram** — the Sync-channel fallback with commit-then-reveal ephemeral X25519 keys. The guest must
  already be signed in to Telegram; hosts list pending requests and review them.

Sessions live in this process only; each runs as one background task. Codes, SAS emojis, login
tokens, and keys are never logged.

Modules: `codec` (error codes, limits, encoding), `messages` (relay application messages), `fallback_messages`
(Sync-channel messages), `session` (views, timeouts, session record), `core` (session state machine and device
checks), `relay_flow` and `fallback_flow` (the two transports), `service` (`PairingService`, the public API).
"""

from bento.application.pairing.codec import (
    DEVICE_REMOVED_REASON,
    FALLBACK_PROTOCOL_VERSION,
    FALLBACK_REQUEST_TTL_SECONDS,
    MAX_DEVICE_NAME_CHARS,
    MAX_FALLBACK_GRANT_BYTES,
    MAX_FALLBACK_MESSAGE_BYTES,
    MAX_FALLBACK_TEXT_CHARS,
    MAX_LOGIN_TOKEN_BYTES,
    MAX_OFFERED_DEVICES,
    MAX_PENDING_GRANTS,
    MAX_SEALED_KEYRING_BYTES,
    PAIRING_TTL_SECONDS,
    b64url_decode,
    decode_public_key,
    generate_pairing_code,
    normalize_device_name,
    pairing_error,
    parse_platform,
)
from bento.application.pairing.fallback_messages import (
    FallbackKind,
    FallbackMessage,
    FallbackRequest,
    fallback_payload,
    parse_fallback_message,
)
from bento.application.pairing.messages import (
    JoinRequest,
    MessageType,
    PeerMessage,
    VaultGrant,
    join_request_message,
    parse_peer_message,
    vault_grant_message,
)
from bento.application.pairing.service import PairingService
from bento.application.pairing.session import (
    CommitmentVerifier,
    LocalDeviceInfo,
    PairingRequestView,
    PairingTimeouts,
    PairingView,
)
from bento.domain.sync_codec import b64url_encode

__all__ = [
    "DEVICE_REMOVED_REASON",
    "FALLBACK_PROTOCOL_VERSION",
    "FALLBACK_REQUEST_TTL_SECONDS",
    "MAX_DEVICE_NAME_CHARS",
    "MAX_FALLBACK_GRANT_BYTES",
    "MAX_FALLBACK_MESSAGE_BYTES",
    "MAX_FALLBACK_TEXT_CHARS",
    "MAX_LOGIN_TOKEN_BYTES",
    "MAX_OFFERED_DEVICES",
    "MAX_PENDING_GRANTS",
    "MAX_SEALED_KEYRING_BYTES",
    "PAIRING_TTL_SECONDS",
    "CommitmentVerifier",
    "FallbackKind",
    "FallbackMessage",
    "FallbackRequest",
    "JoinRequest",
    "LocalDeviceInfo",
    "MessageType",
    "PairingRequestView",
    "PairingService",
    "PairingTimeouts",
    "PairingView",
    "PeerMessage",
    "VaultGrant",
    "b64url_decode",
    "b64url_encode",
    "decode_public_key",
    "fallback_payload",
    "generate_pairing_code",
    "join_request_message",
    "normalize_device_name",
    "pairing_error",
    "parse_fallback_message",
    "parse_peer_message",
    "parse_platform",
    "vault_grant_message",
]
