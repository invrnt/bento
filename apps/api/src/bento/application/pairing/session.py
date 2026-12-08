"""Service-facing views and settings, plus the in-process session record and its control-flow events."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass, field
from datetime import UTC, datetime
from typing import Literal, Protocol

from bento.application.pairing.codec import DEVICE_REMOVED_REASON, FALLBACK_REQUEST_TTL_SECONDS, PAIRING_TTL_SECONDS
from bento.application.pairing.fallback_messages import FallbackMessage, FallbackRequest
from bento.application.pairing.messages import PeerMessage
from bento.domain.account import LoginStep
from bento.domain.devices import DevicePlatform
from bento.domain.pairing import (
    PairingCode,
    PairingPeer,
    PairingRole,
    PairingSession,
    PairingState,
    PairingTransport,
    PairingVaultInfo,
)
from bento.domain.vault import VaultLayout
from bento.ports.pairing import PairingChannelPort


class CommitmentVerifier(Protocol):
    """Host-side check of a revealed guest ephemeral key (`adapters.security.verify_commitment`)."""

    def __call__(self, commitment: str, *, eph_pub: bytes, device_public_key: bytes, request_id: str) -> bool: ...


@dataclass(frozen=True, slots=True)
class LocalDeviceInfo:
    """How this device introduces itself to a host before it has a device row."""

    name: str
    platform: DevicePlatform
    app_version: str


@dataclass(frozen=True, slots=True)
class PairingTimeouts:
    """Seconds. Defaults follow the protocol; tests shrink them."""

    session_ttl: float = PAIRING_TTL_SECONDS
    step: float = 30.0
    login_token_wait: float = 30.0
    login_accept_attempts: int = 3
    login_poll_interval: float = 2.0
    authorization_grace: float = 30.0
    terminal_retention: float = 600.0
    request_ttl: float = FALLBACK_REQUEST_TTL_SECONDS
    fallback_poll_interval: float = 2.0
    review_wait: float = 10.0
    nameplate_attempts: int = 5
    cleanup: float = 5.0


@dataclass(frozen=True, slots=True)
class PairingView:
    """A pairing session as shown to the local UI. `telegram_login_url` is this device's own QR login link."""

    session: PairingSession
    telegram_login_url: str | None = None
    error_message: str | None = None


@dataclass(frozen=True, slots=True)
class PairingRequestView:
    id: str
    device_name: str
    platform: DevicePlatform
    created_at: datetime


@dataclass(frozen=True, slots=True)
class _Command:
    kind: Literal["approve", "reject", "confirm"]


@dataclass(frozen=True, slots=True)
class _Peer:
    message: PeerMessage


@dataclass(frozen=True, slots=True)
class _Closed:
    code: str


@dataclass(frozen=True, slots=True)
class _Fallback:
    message: FallbackMessage


_Event = _Command | _Peer | _Closed | _Fallback


class _Abort(Exception):  # noqa: N818 - internal control-flow signal
    def __init__(self, state: PairingState, code: str | None = None) -> None:
        super().__init__(state.value)
        self.state = state
        self.code = code


def _rejection(reason: str | None) -> _Abort:
    """How a guest ends when the other device refuses it."""
    if reason == DEVICE_REMOVED_REASON:
        return _Abort(PairingState.FAILED, "pairing_device_removed")
    return _Abort(PairingState.REJECTED)


@dataclass(eq=False)
class _Session:
    id: str
    role: PairingRole
    transport: PairingTransport
    state: PairingState
    expires_at: datetime
    deadline: float
    code: PairingCode | None = field(default=None, repr=False)
    peer: PairingPeer | None = None
    sas: tuple[str, ...] | None = field(default=None, repr=False)
    telegram_login_url: str | None = field(default=None, repr=False)
    error_code: str | None = None
    error_message: str | None = None
    request_id: str | None = None
    vault: PairingVaultInfo | None = None
    confirmed: bool = False
    shows_code: bool = False
    """This device displays `code` (it generated it); a host that scanned the code never echoes it."""
    events: asyncio.Queue[_Event] = field(default_factory=asyncio.Queue)
    changed: asyncio.Event = field(default_factory=asyncio.Event)
    task: asyncio.Task[None] | None = None
    pump: asyncio.Task[None] | None = None
    channel: PairingChannelPort | None = None
    cleanup_layout: VaultLayout | None = None
    cleanup_ids: set[int] = field(default_factory=set)
    finished_at: float | None = None
    started: bool = False
    cleaned: bool = False


_LOGIN_IN_FLIGHT = frozenset({LoginStep.CODE_REQUIRED, LoginStep.PASSWORD_REQUIRED})
"""Login steps the guest never replaces with a fresh QR login."""


@dataclass
class _GuestLogin:
    authorized: bool
    sent_token: bytes | None = field(default=None, repr=False)
    want_token: bool = False
    login_failed: bool = False
    grace_deadline: float | None = None


class _FallbackIndex:
    """Host-side cursor over pairing messages in the Sync channel, shared by listing and reviews."""

    def __init__(self) -> None:
        self.lock = asyncio.Lock()
        self.vault_id: str | None = None
        self.cursor: int | None = None
        self.requests: dict[str, FallbackRequest] = {}
        self.answered: set[str] = set()
        self.revealed: set[str] = set()
        """Requests whose guest already revealed its key, i.e. accepted some device's offer."""
        self.subscribers: dict[str, _Session] = {}

    def reset(self, vault_id: str) -> None:
        self.vault_id = vault_id
        self.cursor = None
        self.requests.clear()
        self.answered.clear()
        self.revealed.clear()


def _utcnow() -> datetime:
    return datetime.now(UTC)


_SAS_STATES = frozenset(
    {
        PairingState.AWAITING_APPROVAL,
        PairingState.APPROVING,
        PairingState.NEEDS_TELEGRAM_LOGIN,
        PairingState.BOOTSTRAPPING,
    }
)
