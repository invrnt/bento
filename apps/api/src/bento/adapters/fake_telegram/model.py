"""Values the fake Telegram cloud returns, and the errors it raises (shaped like the MTProto adapter's)."""

from __future__ import annotations

import base64
import dataclasses
from dataclasses import dataclass, field
from datetime import datetime
from enum import StrEnum
from pathlib import Path

from bento.domain.errors import StorageUnavailableError
from bento.domain.storage import StorageBackend
from bento.domain.telegram import TelegramChatKind, TelegramMediaKind


class ChatRole(StrEnum):
    """A member's role in a chat. Groups use `subscriber` for plain members."""

    CREATOR = "creator"
    ADMIN = "admin"
    SUBSCRIBER = "subscriber"


@dataclass(frozen=True, slots=True)
class FakeAdminRights:
    """`ChatAdminRights` reduced to what broadcast channels use (`post` = `post_messages`, and so on)."""

    post: bool = False
    edit: bool = False
    delete: bool = False
    pin: bool = False
    invite: bool = False
    ban: bool = False
    change_info: bool = False
    add_admins: bool = False

    @classmethod
    def full(cls) -> FakeAdminRights:
        return cls(**{item.name: True for item in dataclasses.fields(cls)})

    @classmethod
    def from_json(cls, payload: dict[str, object] | None) -> FakeAdminRights:
        names = {item.name for item in dataclasses.fields(cls)}
        return cls(**{key: bool(value) for key, value in (payload or {}).items() if key in names})

    def to_json(self) -> dict[str, bool]:
        return {item.name: bool(getattr(self, item.name)) for item in dataclasses.fields(self)}

    def any(self) -> bool:
        return any(self.to_json().values())

    def covers(self, other: FakeAdminRights) -> bool:
        """Every right granted by `other` is also granted here."""
        mine = self.to_json()
        return all(mine[name] for name, granted in other.to_json().items() if granted)


@dataclass(frozen=True, slots=True)
class FakeMedia:
    kind: TelegramMediaKind
    filename: str
    mime_type: str
    size_bytes: int


@dataclass(frozen=True, slots=True)
class FakeMessage:
    id: int
    date: datetime
    text: str | None = None
    media: FakeMedia | None = None
    reactions: tuple[str, ...] = ()
    edit_date: datetime | None = None
    from_id: int | None = None
    # `(user_id, emoji)` per reacting account; `reactions` lists the same emojis in that order.
    user_reactions: tuple[tuple[int, str], ...] = ()


@dataclass(frozen=True, slots=True)
class FakeChat:
    """A chat as one account (the viewer) sees it: `creator`, `role`, mute/archive state are the viewer's."""

    id: int
    kind: TelegramChatKind
    title: str
    about: str = ""
    creator: bool = False
    pinned_message_id: int | None = None
    muted: bool = False
    archived: bool = False
    last_message_id: int = 0
    last_message_at: datetime | None = None
    broadcast: bool = False
    role: ChatRole | None = None
    admin_rights: FakeAdminRights | None = None
    participants_count: int = 0
    # Join requests waiting for approval, reported only to viewers who may approve them (`UpdatePendingJoinRequests`).
    pending_join_requests: int = 0


@dataclass(frozen=True, slots=True)
class FakeAuthorization:
    id: str
    hash: int
    device_model: str
    platform: str
    app_name: str
    created_at: datetime
    last_active_at: datetime
    user_id: int = 777000001


@dataclass(frozen=True, slots=True)
class FakeLoginToken:
    token: bytes
    created_at: datetime
    expires_at: datetime
    approved_authorization_id: str | None = None

    @property
    def url(self) -> str:
        return f"tg://login?token={encode_token(self.token)}"


@dataclass(frozen=True, slots=True)
class DocumentUpload:
    """Bytes or a file to attach; staged outside the lock before the message is created."""

    source: bytes | Path
    filename: str
    mime_type: str | None = None
    kind: TelegramMediaKind | None = None


@dataclass(frozen=True, slots=True)
class FakeParticipant:
    """`channels.getParticipants` row. `contact`: the participant is in the viewer's contacts."""

    user_id: int
    role: ChatRole
    date: datetime
    admin_rights: FakeAdminRights | None = None
    inviter_id: int | None = None
    promoted_by: int | None = None
    contact: bool = False


@dataclass(frozen=True, slots=True)
class FakeInvite:
    """`ChatInviteExported`. `requested`: pending join requests made through this link."""

    hash: str
    chat_id: int
    admin_id: int
    date: datetime
    title: str | None = None
    request_needed: bool = False
    expire_date: datetime | None = None
    usage_limit: int | None = None
    usage: int = 0
    requested: int = 0
    revoked: bool = False

    @property
    def link(self) -> str:
        return f"https://t.me/+{self.hash}"


@dataclass(frozen=True, slots=True)
class FakeInviteCheck:
    """`messages.checkChatInvite`: `ChatInviteAlready` (`already_member`, with `chat_id`) or `ChatInvite`."""

    already_member: bool
    title: str
    about: str = ""
    broadcast: bool = False
    request_needed: bool = False
    participants_count: int = 0
    chat_id: int | None = None


@dataclass(frozen=True, slots=True)
class FakeInviteImporter:
    """`ChatInviteImporter`: a join request (`requested`) or an account that joined through a link."""

    user_id: int
    date: datetime
    requested: bool
    invite_hash: str | None = None
    approved_by: int | None = None
    contact: bool = False
    about: str | None = None


@dataclass(frozen=True, slots=True)
class FakePerson:
    """A seeded or added account of the fake cloud (`short` picks it in `BENTO_FAKE_TELEGRAM_ACCOUNT`)."""

    user_id: int
    short: str
    name: str
    username: str
    phone: str
    contacts: tuple[int, ...] = field(default_factory=tuple)
    photo: bool = True


def encode_token(token: bytes) -> str:
    return base64.urlsafe_b64encode(token).rstrip(b"=").decode("ascii")


def missing_remote() -> StorageUnavailableError:
    return StorageUnavailableError(StorageBackend.TELEGRAM.value)


def telegram_error(reason: str) -> StorageUnavailableError:
    """What `map_telethon_error` makes of an `RPCError`: `storage_unavailable` with the RPC name as `reason`."""
    error = missing_remote()
    error.details["reason"] = reason
    return error


CHAT_ADMIN_REQUIRED = "CHAT_ADMIN_REQUIRED"
CHAT_WRITE_FORBIDDEN = "CHAT_WRITE_FORBIDDEN"
CHANNEL_PRIVATE = "CHANNEL_PRIVATE"
MESSAGE_AUTHOR_REQUIRED = "MESSAGE_AUTHOR_REQUIRED"
MESSAGE_DELETE_FORBIDDEN = "MESSAGE_DELETE_FORBIDDEN"
USER_NOT_PARTICIPANT = "USER_NOT_PARTICIPANT"
USER_ALREADY_PARTICIPANT = "USER_ALREADY_PARTICIPANT"
USER_CREATOR = "USER_CREATOR"
USER_ADMIN_INVALID = "USER_ADMIN_INVALID"
RIGHT_FORBIDDEN = "RIGHT_FORBIDDEN"
INVITE_REQUEST_SENT = "INVITE_REQUEST_SENT"
INVITE_HASH_EXPIRED = "INVITE_HASH_EXPIRED"
INVITE_HASH_INVALID = "INVITE_HASH_INVALID"
HIDE_REQUESTER_MISSING = "HIDE_REQUESTER_MISSING"
CHAT_TYPE_INVALID = "CHAT_TYPE_INVALID"
USER_ID_INVALID = "USER_ID_INVALID"
