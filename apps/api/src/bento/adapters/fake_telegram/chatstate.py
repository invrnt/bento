"""Pure functions over one chat's JSON payload: legacy upgrade, per-viewer views and the permission rules.

Chat payload (`chats/<dir>/chat.json`):

    {"id", "kind", "title", "about", "broadcast", "pinned_message_id", "next_message_id", "deleted",
     "messages": [{"id", "date", "text", "media", "from_id", "reactions": {"<user_id>": emoji}, "edit_date"}],
     "members": {"<user_id>": {"role", "rights", "date", "inviter_id", "promoted_by"}},
     "banned": {"<user_id>": {"date", "by"}}, "views": {"<user_id>": {"muted", "archived"}},
     "invites": {"<hash>": {...}}, "requests": {"<user_id>": {"date", "invite_hash", "about"}},
     "importers": [{"user_id", "date", "invite_hash", "approved_by"}]}

Payloads written by the single-account simulator (no `members`) are upgraded on read; the upgrade is deterministic,
so readers never need to write.
"""

from __future__ import annotations

from datetime import UTC, datetime
from typing import Any

from bento.adapters.fake_telegram.model import (
    CHANNEL_PRIVATE,
    CHAT_WRITE_FORBIDDEN,
    ChatRole,
    FakeAdminRights,
    FakeChat,
    FakeMedia,
    FakeMessage,
    missing_remote,
    telegram_error,
)
from bento.adapters.fake_telegram.people import DEFAULT_USER_ID, EXTERNAL_CREATOR_ID
from bento.domain.telegram import TelegramChatKind, TelegramMediaKind

_EPOCH_TEXT = datetime(2026, 1, 1, tzinfo=UTC).isoformat()


def new_chat(
    chat_id: int,
    kind: TelegramChatKind,
    title: str,
    *,
    about: str = "",
    owner: int,
    members: dict[int, ChatRole] | None = None,
    date: datetime | None = None,
) -> dict[str, Any]:
    joined = (date or datetime.now(UTC)).isoformat()
    roster = {owner: ChatRole.CREATOR, **(members or {})}
    return {
        "id": chat_id,
        "kind": kind.value,
        "title": title,
        "about": about,
        "broadcast": kind == TelegramChatKind.CHANNEL,
        "pinned_message_id": None,
        "next_message_id": 1,
        "deleted": False,
        "messages": [],
        "members": {str(user_id): member_record(role, date=joined) for user_id, role in roster.items()},
        "banned": {},
        "views": {},
        "invites": {},
        "requests": {},
        "importers": [],
    }


def member_record(
    role: ChatRole,
    *,
    date: str,
    rights: FakeAdminRights | None = None,
    inviter_id: int | None = None,
    promoted_by: int | None = None,
) -> dict[str, Any]:
    return {
        "role": role.value,
        "rights": rights.to_json() if rights is not None else None,
        "date": date,
        "inviter_id": inviter_id,
        "promoted_by": promoted_by,
    }


def upgrade_chat(payload: dict[str, Any]) -> dict[str, Any]:
    """Single-account payloads get the default account as member (creator when `creator` was set)."""
    if "members" in payload:
        return payload
    kind = TelegramChatKind(payload["kind"])
    creator = bool(payload.pop("creator", False))
    date = payload["messages"][0]["date"] if payload.get("messages") else _EPOCH_TEXT
    if kind == TelegramChatKind.CHANNEL and not creator:
        members = {
            str(EXTERNAL_CREATOR_ID): member_record(ChatRole.CREATOR, date=date),
            str(DEFAULT_USER_ID): member_record(ChatRole.SUBSCRIBER, date=date),
        }
    elif kind == TelegramChatKind.GROUP and not creator:
        members = {str(DEFAULT_USER_ID): member_record(ChatRole.SUBSCRIBER, date=date)}
    else:
        members = {str(DEFAULT_USER_ID): member_record(ChatRole.CREATOR, date=date)}
    payload["members"] = members
    payload["broadcast"] = kind == TelegramChatKind.CHANNEL
    payload["deleted"] = False
    payload["views"] = {
        str(DEFAULT_USER_ID): {
            "muted": bool(payload.pop("muted", False)),
            "archived": bool(payload.pop("archived", False)),
        }
    }
    for key, empty in (("banned", {}), ("invites", {}), ("requests", {}), ("importers", [])):
        payload.setdefault(key, empty)
    for message in payload["messages"]:
        message.setdefault("from_id", DEFAULT_USER_ID)
        reactions = message.get("reactions")
        if isinstance(reactions, list):
            message["reactions"] = {str(DEFAULT_USER_ID): reactions[-1]} if reactions else {}
    return payload


# Roles and rights ---------------------------------------------------------------------------------------------


def member(payload: dict[str, Any], user_id: int) -> dict[str, Any] | None:
    return payload["members"].get(str(user_id))


def role_of(payload: dict[str, Any], user_id: int) -> ChatRole | None:
    record = member(payload, user_id)
    return ChatRole(record["role"]) if record is not None else None


def rights_of(payload: dict[str, Any], user_id: int) -> FakeAdminRights | None:
    """Full rights for the creator, the granted ones for an admin, None otherwise."""
    record = member(payload, user_id)
    if record is None:
        return None
    if record["role"] == ChatRole.CREATOR.value:
        return FakeAdminRights.full()
    if record["role"] == ChatRole.ADMIN.value:
        return FakeAdminRights.from_json(record.get("rights"))
    return None


def has_right(payload: dict[str, Any], user_id: int, right: str) -> bool:
    rights = rights_of(payload, user_id)
    return rights is not None and bool(getattr(rights, right))


def is_broadcast(payload: dict[str, Any]) -> bool:
    return bool(payload.get("broadcast"))


def require_visible(payload: dict[str, Any] | None, user_id: int) -> dict[str, Any]:
    """The payload when `user_id` may read the chat; deleted chats and non-members get `CHANNEL_PRIVATE`."""
    if payload is None:
        raise missing_remote()
    if payload.get("deleted") or member(payload, user_id) is None:
        raise telegram_error(CHANNEL_PRIVATE)
    return payload


def can_post(payload: dict[str, Any], user_id: int) -> bool:
    if member(payload, user_id) is None:
        return False
    return has_right(payload, user_id, "post") if is_broadcast(payload) else True


def require_post(payload: dict[str, Any], user_id: int) -> None:
    if not can_post(payload, user_id):
        raise telegram_error(CHAT_WRITE_FORBIDDEN)


def can_pin(payload: dict[str, Any], user_id: int) -> bool:
    """Broadcast channels: the creator or `edit`. Groups: `pin`. Private chats: anyone in them."""
    kind = TelegramChatKind(payload["kind"])
    if kind in (TelegramChatKind.SAVED, TelegramChatKind.USER):
        return member(payload, user_id) is not None
    if is_broadcast(payload):
        return has_right(payload, user_id, "edit")
    return has_right(payload, user_id, "pin")


def can_edit_message(payload: dict[str, Any], user_id: int, message: dict[str, Any]) -> bool:
    if int(message.get("from_id") or 0) == user_id:
        return can_post(payload, user_id)
    return is_broadcast(payload) and has_right(payload, user_id, "edit")


def can_delete_message(payload: dict[str, Any], user_id: int, message: dict[str, Any]) -> bool:
    kind = TelegramChatKind(payload["kind"])
    if kind in (TelegramChatKind.SAVED, TelegramChatKind.USER):
        return member(payload, user_id) is not None
    if int(message.get("from_id") or 0) == user_id:
        return can_post(payload, user_id)
    return has_right(payload, user_id, "delete")


def can_invite(payload: dict[str, Any], user_id: int) -> bool:
    return has_right(payload, user_id, "invite")


# Views --------------------------------------------------------------------------------------------------------


def chat_view(payload: dict[str, Any], viewer: int) -> FakeChat:
    record = member(payload, viewer)
    role = ChatRole(record["role"]) if record is not None else None
    view = payload["views"].get(str(viewer)) or {}
    messages = payload["messages"]
    return FakeChat(
        id=int(payload["id"]),
        kind=TelegramChatKind(payload["kind"]),
        title=str(payload["title"]),
        about=str(payload.get("about") or ""),
        creator=role == ChatRole.CREATOR,
        pinned_message_id=payload.get("pinned_message_id"),
        muted=bool(view.get("muted")),
        archived=bool(view.get("archived")),
        last_message_id=int(payload["next_message_id"]) - 1,
        last_message_at=parse_date(messages[-1]["date"]) if messages else None,
        broadcast=is_broadcast(payload),
        role=role,
        admin_rights=rights_of(payload, viewer) if role in (ChatRole.CREATOR, ChatRole.ADMIN) else None,
        participants_count=len(payload["members"]),
        pending_join_requests=len(payload["requests"]) if can_invite(payload, viewer) else 0,
    )


def message_view(payload: dict[str, Any]) -> FakeMessage:
    attached = payload.get("media")
    reactions = payload.get("reactions") or {}
    if isinstance(reactions, list):  # not upgraded yet (only while a legacy chat is being read)
        reactions = {str(DEFAULT_USER_ID): reactions[-1]} if reactions else {}
    pairs = tuple((int(user_id), str(emoji)) for user_id, emoji in reactions.items())
    from_id = payload.get("from_id")
    return FakeMessage(
        id=int(payload["id"]),
        date=parse_date(payload["date"]),
        text=payload.get("text"),
        media=None
        if attached is None
        else FakeMedia(
            kind=TelegramMediaKind(attached["kind"]),
            filename=str(attached["filename"]),
            mime_type=str(attached["mime_type"]),
            size_bytes=int(attached["size_bytes"]),
        ),
        reactions=tuple(emoji for _, emoji in pairs),
        edit_date=parse_date(payload["edit_date"]) if payload.get("edit_date") else None,
        from_id=int(from_id) if from_id is not None else None,
        user_reactions=pairs,
    )


def parse_date(value: str) -> datetime:
    parsed = datetime.fromisoformat(value)
    return parsed if parsed.tzinfo is not None else parsed.replace(tzinfo=UTC)
