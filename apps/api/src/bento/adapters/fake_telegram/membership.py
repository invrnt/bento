"""Channel membership for the fake cloud: participants, admin rights, bans, leaving, deletion, invite links and
join requests. Mixed into `FakeTelegramCloud`, whose storage helpers it uses.

Rules (mirroring Telegram broadcast channels): the creator can do everything and cannot leave (`USER_CREATOR`);
admins act within their rights and may only edit or ban admins they promoted; subscribers can read and react.
Invite links (`request_needed`, `expire_date`, `usage_limit`, `title`) are exported by accounts with `invite`;
an import either joins directly or records a join request and answers `INVITE_REQUEST_SENT`.
"""

from __future__ import annotations

import secrets
from collections.abc import Iterable
from datetime import datetime
from typing import Any

from bento.adapters.fake_telegram import chatstate
from bento.adapters.fake_telegram.chatstate import member_record, parse_date
from bento.adapters.fake_telegram.model import (
    CHANNEL_PRIVATE,
    CHAT_ADMIN_REQUIRED,
    CHAT_TYPE_INVALID,
    HIDE_REQUESTER_MISSING,
    INVITE_HASH_EXPIRED,
    INVITE_HASH_INVALID,
    INVITE_REQUEST_SENT,
    RIGHT_FORBIDDEN,
    USER_ADMIN_INVALID,
    USER_ALREADY_PARTICIPANT,
    USER_CREATOR,
    USER_ID_INVALID,
    USER_NOT_PARTICIPANT,
    ChatRole,
    FakeAdminRights,
    FakeChat,
    FakeInvite,
    FakeInviteCheck,
    FakeInviteImporter,
    FakeParticipant,
    missing_remote,
    telegram_error,
)
from bento.domain.telegram import TelegramChatKind


class ChannelMembership:
    """Uses `FakeTelegramCloud`'s `locked`, `now`, `_actor`, `_read_cloud`, `_write_cloud`, `_read_chat_payload`,
    `_visible_payload`, `_write_chat` and `_remove_documents`."""

    # Participants and rights

    def participants(self, chat_id: int, *, actor: int | None = None) -> tuple[FakeParticipant, ...]:
        """`channels.getParticipants`: admins (and the creator) of a broadcast channel only."""
        viewer = self._actor(actor)
        payload = self._visible_payload(chat_id, viewer)
        if chatstate.is_broadcast(payload) and chatstate.rights_of(payload, viewer) is None:
            raise telegram_error(CHAT_ADMIN_REQUIRED)
        contacts = self._contacts_of(viewer)
        rows = [_participant(payload, int(key), contacts) for key in payload["members"]]
        return tuple(sorted(rows, key=lambda row: (row.date, row.user_id)))

    def invite_to_channel(self, chat_id: int, user_ids: Iterable[int], *, actor: int | None = None) -> FakeChat:
        """`channels.inviteToChannel`: needs `invite`; the people join as subscribers."""
        viewer = self._actor(actor)
        with self.locked():
            payload = self._group_or_channel(chat_id, viewer)
            if not chatstate.can_invite(payload, viewer):
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            for user_id in user_ids:
                self._require_account(user_id)
                if str(user_id) in payload["banned"]:
                    raise telegram_error("USER_KICKED")
                if chatstate.member(payload, user_id) is None:
                    payload["requests"].pop(str(user_id), None)
                    payload["members"][str(user_id)] = member_record(
                        ChatRole.SUBSCRIBER, date=self.now().isoformat(), inviter_id=viewer
                    )
            self._write_chat(payload)
            return chatstate.chat_view(payload, viewer)

    def edit_admin(
        self, chat_id: int, user_id: int, rights: FakeAdminRights | None, *, actor: int | None = None
    ) -> FakeParticipant:
        """`channels.editAdmin`: promote a participant, change its rights, or demote it (None / no rights).

        Needs the creator or `add_admins`; an admin grants only rights it has and edits only admins it promoted.
        """
        viewer = self._actor(actor)
        with self.locked():
            payload = self._group_or_channel(chat_id, viewer)
            own = chatstate.rights_of(payload, viewer)
            if own is None or not own.add_admins:
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            target = chatstate.member(payload, user_id)
            if target is None:
                raise telegram_error(USER_NOT_PARTICIPANT)
            if target["role"] == ChatRole.CREATOR.value:
                raise telegram_error(USER_CREATOR)
            is_creator = chatstate.role_of(payload, viewer) == ChatRole.CREATOR
            if not is_creator:
                if target["role"] == ChatRole.ADMIN.value and target.get("promoted_by") != viewer:
                    raise telegram_error(CHAT_ADMIN_REQUIRED)
                if rights is not None and not own.covers(rights):
                    raise telegram_error(RIGHT_FORBIDDEN)
            if rights is None or not rights.any():
                target.update({"role": ChatRole.SUBSCRIBER.value, "rights": None, "promoted_by": None})
            else:
                target.update({"role": ChatRole.ADMIN.value, "rights": rights.to_json(), "promoted_by": viewer})
            self._write_chat(payload)
            return _participant(payload, int(user_id), self._contacts_of(viewer))

    def edit_banned(self, chat_id: int, user_id: int, *, view_messages: bool = True, actor: int | None = None) -> None:
        """`channels.editBanned`: with `view_messages` remove and ban the account; without, lift the ban."""
        viewer = self._actor(actor)
        with self.locked():
            state = self._read_cloud()
            payload = self._group_or_channel(chat_id, viewer)
            if not chatstate.has_right(payload, viewer, "ban"):
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            target = chatstate.member(payload, user_id)
            if int(user_id) == viewer or (target is not None and target["role"] == ChatRole.CREATOR.value):
                raise telegram_error(USER_ADMIN_INVALID)
            is_creator = chatstate.role_of(payload, viewer) == ChatRole.CREATOR
            if (
                target is not None
                and target["role"] == ChatRole.ADMIN.value
                and not is_creator
                and target.get("promoted_by") != viewer
            ):
                raise telegram_error(USER_ADMIN_INVALID)
            if view_messages:
                self._require_account(user_id)
                payload["members"].pop(str(user_id), None)
                payload["requests"].pop(str(user_id), None)
                payload["views"].pop(str(user_id), None)
                payload["banned"][str(user_id)] = {"date": self.now().isoformat(), "by": viewer}
                if self._drop_from_folders(state, int(chat_id), (int(user_id),)):
                    self._write_cloud(state)
            else:
                payload["banned"].pop(str(user_id), None)
            self._write_chat(payload)

    def leave_channel(self, chat_id: int, *, actor: int | None = None) -> None:
        """`channels.leaveChannel`. The creator cannot leave (`USER_CREATOR`); it deletes the channel instead."""
        viewer = self._actor(actor)
        with self.locked():
            state = self._read_cloud()
            payload = self._read_chat_payload(chat_id, viewer)
            if payload is None:
                raise missing_remote()
            if payload.get("deleted") or str(viewer) in payload["banned"]:
                raise telegram_error(CHANNEL_PRIVATE)
            role = chatstate.role_of(payload, viewer)
            if role is None:
                raise telegram_error(USER_NOT_PARTICIPANT)
            if role == ChatRole.CREATOR:
                raise telegram_error(USER_CREATOR)
            payload["members"].pop(str(viewer), None)
            payload["views"].pop(str(viewer), None)
            self._write_chat(payload)
            if self._drop_from_folders(state, int(chat_id), (viewer,)):
                self._write_cloud(state)

    def delete_channel(self, chat_id: int, *, actor: int | None = None) -> None:
        """`channels.deleteChannel` by the creator: history and documents go; everyone gets `CHANNEL_PRIVATE`."""
        viewer = self._actor(actor)
        with self.locked():
            state = self._read_cloud()
            payload = self._visible_payload(chat_id, viewer)
            if TelegramChatKind(payload["kind"]) != TelegramChatKind.CHANNEL:
                raise telegram_error(CHAT_TYPE_INVALID)
            if chatstate.role_of(payload, viewer) != ChatRole.CREATOR:
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            former = [int(key) for key in payload["members"]]
            for invite_hash in payload["invites"]:
                state["invites"].pop(invite_hash, None)
            payload.update(
                {"deleted": True, "messages": [], "pinned_message_id": None, "requests": {}, "views": {}, "invites": {}}
            )
            self._drop_from_folders(state, int(chat_id), former)
            self._write_chat(payload)
            self._write_cloud(state)
        self._remove_documents(int(chat_id))

    # Invite links

    def export_chat_invite(
        self,
        chat_id: int,
        *,
        request_needed: bool = False,
        expire_date: datetime | None = None,
        usage_limit: int | None = None,
        title: str | None = None,
        actor: int | None = None,
    ) -> FakeInvite:
        """`messages.exportChatInvite`: needs `invite` (the creator has it)."""
        viewer = self._actor(actor)
        with self.locked():
            state = self._read_cloud()
            payload = self._group_or_channel(chat_id, viewer)
            if not chatstate.can_invite(payload, viewer):
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            invite_hash = secrets.token_urlsafe(12)
            payload["invites"][invite_hash] = {
                "admin_id": viewer,
                "date": self.now().isoformat(),
                "title": title,
                "request_needed": bool(request_needed),
                "expire_date": expire_date.isoformat() if expire_date is not None else None,
                "usage_limit": int(usage_limit) if usage_limit else None,
                "usage": 0,
                "revoked": False,
            }
            state["invites"][invite_hash] = int(chat_id)
            self._write_chat(payload)
            self._write_cloud(state)
            return _invite(payload, invite_hash)

    def revoke_chat_invite(self, chat_id: int, invite_hash: str, *, actor: int | None = None) -> FakeInvite:
        """`messages.editExportedChatInvite(revoked=True)`: the creator, or the admin who made the link."""
        viewer = self._actor(actor)
        with self.locked():
            payload = self._group_or_channel(chat_id, viewer)
            record = payload["invites"].get(invite_hash)
            if record is None:
                raise telegram_error(INVITE_HASH_INVALID)
            is_creator = chatstate.role_of(payload, viewer) == ChatRole.CREATOR
            if not is_creator and not (record["admin_id"] == viewer and chatstate.can_invite(payload, viewer)):
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            record["revoked"] = True
            self._write_chat(payload)
            return _invite(payload, invite_hash)

    def chat_invites(self, chat_id: int, *, revoked: bool = False, actor: int | None = None) -> tuple[FakeInvite, ...]:
        """`messages.getExportedChatInvites`: the creator sees every link, an admin its own."""
        viewer = self._actor(actor)
        payload = self._group_or_channel(chat_id, viewer)
        if not chatstate.can_invite(payload, viewer):
            raise telegram_error(CHAT_ADMIN_REQUIRED)
        is_creator = chatstate.role_of(payload, viewer) == ChatRole.CREATOR
        return tuple(
            _invite(payload, invite_hash)
            for invite_hash, record in payload["invites"].items()
            if bool(record["revoked"]) == revoked and (is_creator or record["admin_id"] == viewer)
        )

    def check_chat_invite(self, invite_hash: str, *, actor: int | None = None) -> FakeInviteCheck:
        """`messages.checkChatInvite`, usable before joining."""
        viewer = self._actor(actor)
        payload = self._invite_target(invite_hash)
        if chatstate.member(payload, viewer) is not None:
            return FakeInviteCheck(
                already_member=True,
                title=str(payload["title"]),
                about=str(payload.get("about") or ""),
                broadcast=chatstate.is_broadcast(payload),
                participants_count=len(payload["members"]),
                chat_id=int(payload["id"]),
            )
        record = payload["invites"][invite_hash]
        self._require_usable(record)
        return FakeInviteCheck(
            already_member=False,
            title=str(payload["title"]),
            about=str(payload.get("about") or ""),
            broadcast=chatstate.is_broadcast(payload),
            request_needed=bool(record["request_needed"]),
            participants_count=len(payload["members"]),
        )

    def import_chat_invite(self, invite_hash: str, *, actor: int | None = None) -> FakeChat:
        """`messages.importChatInvite`: joins, or files a join request and raises `INVITE_REQUEST_SENT`."""
        viewer = self._actor(actor)
        with self.locked():
            payload = self._invite_target(invite_hash)
            if chatstate.member(payload, viewer) is not None:
                raise telegram_error(USER_ALREADY_PARTICIPANT)
            if str(viewer) in payload["banned"]:
                raise telegram_error(CHANNEL_PRIVATE)
            record = payload["invites"][invite_hash]
            self._require_usable(record)
            now = self.now().isoformat()
            if record["request_needed"]:
                payload["requests"].setdefault(str(viewer), {"date": now, "invite_hash": invite_hash, "about": None})
                self._write_chat(payload)
                raise telegram_error(INVITE_REQUEST_SENT)
            self._admit(payload, viewer, invite_hash, approved_by=None)
            self._write_chat(payload)
            return chatstate.chat_view(payload, viewer)

    # Join requests

    def invite_importers(
        self,
        chat_id: int,
        *,
        requested: bool = False,
        invite_hash: str | None = None,
        actor: int | None = None,
    ) -> tuple[FakeInviteImporter, ...]:
        """`messages.getChatInviteImporters`: pending join requests (`requested`) or who joined through links.

        Newest first; `contact` says whether the account is one of `actor`'s contacts. Needs `invite`.
        """
        viewer = self._actor(actor)
        payload = self._group_or_channel(chat_id, viewer)
        if not chatstate.can_invite(payload, viewer):
            raise telegram_error(CHAT_ADMIN_REQUIRED)
        contacts = self._contacts_of(viewer)
        if requested:
            rows = [
                FakeInviteImporter(
                    user_id=int(key),
                    date=parse_date(item["date"]),
                    requested=True,
                    invite_hash=item.get("invite_hash"),
                    contact=int(key) in contacts,
                    about=item.get("about"),
                )
                for key, item in payload["requests"].items()
            ]
        else:
            rows = [
                FakeInviteImporter(
                    user_id=int(item["user_id"]),
                    date=parse_date(item["date"]),
                    requested=False,
                    invite_hash=item.get("invite_hash"),
                    approved_by=item.get("approved_by"),
                    contact=int(item["user_id"]) in contacts,
                )
                for item in payload["importers"]
            ]
        if invite_hash is not None:
            rows = [row for row in rows if row.invite_hash == invite_hash]
        return tuple(sorted(rows, key=lambda row: (row.date, row.user_id), reverse=True))

    def join_requests(
        self, chat_id: int, *, invite_hash: str | None = None, actor: int | None = None
    ) -> tuple[FakeInviteImporter, ...]:
        return self.invite_importers(chat_id, requested=True, invite_hash=invite_hash, actor=actor)

    def hide_join_request(self, chat_id: int, user_id: int, *, approved: bool, actor: int | None = None) -> None:
        """`messages.hideChatJoinRequest`: approve (the account joins as subscriber) or dismiss."""
        viewer = self._actor(actor)
        with self.locked():
            payload = self._group_or_channel(chat_id, viewer)
            if not chatstate.can_invite(payload, viewer):
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            request = payload["requests"].pop(str(user_id), None)
            if request is None:
                raise telegram_error(HIDE_REQUESTER_MISSING)
            if approved:
                self._admit(payload, int(user_id), request.get("invite_hash"), approved_by=viewer)
            self._write_chat(payload)

    # Helpers

    def _group_or_channel(self, chat_id: int, viewer: int) -> dict[str, Any]:
        payload = self._visible_payload(chat_id, viewer)
        if TelegramChatKind(payload["kind"]) not in (TelegramChatKind.CHANNEL, TelegramChatKind.GROUP):
            raise telegram_error(CHAT_TYPE_INVALID)
        return payload

    def _invite_target(self, invite_hash: str) -> dict[str, Any]:
        chat_id = self._read_cloud()["invites"].get(invite_hash)
        if chat_id is None:
            raise telegram_error(INVITE_HASH_INVALID)
        payload = self._read_chat_payload(int(chat_id), self._actor(None))
        if payload is None or payload.get("deleted") or invite_hash not in payload["invites"]:
            raise telegram_error(INVITE_HASH_EXPIRED)
        return payload

    def _require_usable(self, record: dict[str, Any]) -> None:
        expired = record.get("expire_date") is not None and parse_date(record["expire_date"]) <= self.now()
        exhausted = record.get("usage_limit") is not None and int(record["usage"]) >= int(record["usage_limit"])
        if record.get("revoked") or expired or exhausted:
            raise telegram_error(INVITE_HASH_EXPIRED)

    def _admit(
        self, payload: dict[str, Any], user_id: int, invite_hash: str | None, *, approved_by: int | None
    ) -> None:
        now = self.now().isoformat()
        if chatstate.member(payload, user_id) is None:
            payload["members"][str(user_id)] = member_record(ChatRole.SUBSCRIBER, date=now)
        record = payload["invites"].get(invite_hash or "")
        if record is not None:
            record["usage"] = int(record["usage"]) + 1
        payload["importers"].append(
            {"user_id": user_id, "date": now, "invite_hash": invite_hash, "approved_by": approved_by}
        )

    def _require_account(self, user_id: int) -> None:
        if str(int(user_id)) not in self._read_cloud()["accounts"]:
            raise telegram_error(USER_ID_INVALID)

    def _contacts_of(self, user_id: int) -> frozenset[int]:
        record = self._read_cloud()["accounts"].get(str(user_id)) or {}
        return frozenset(int(item) for item in record.get("contacts") or ())

    @staticmethod
    def _drop_from_folders(state: dict[str, Any], chat_id: int, user_ids: Iterable[int]) -> bool:
        changed = False
        for user_id in user_ids:
            record = state["accounts"].get(str(user_id))
            for members in (record or {}).get("folders", {}).values():
                if chat_id in members:
                    members.remove(chat_id)
                    changed = True
        return changed


def _participant(payload: dict[str, Any], user_id: int, contacts: frozenset[int]) -> FakeParticipant:
    record = payload["members"][str(user_id)]
    role = ChatRole(record["role"])
    return FakeParticipant(
        user_id=user_id,
        role=role,
        date=parse_date(record["date"]),
        admin_rights=chatstate.rights_of(payload, user_id) if role != ChatRole.SUBSCRIBER else None,
        inviter_id=record.get("inviter_id"),
        promoted_by=record.get("promoted_by"),
        contact=user_id in contacts,
    )


def _invite(payload: dict[str, Any], invite_hash: str) -> FakeInvite:
    record = payload["invites"][invite_hash]
    return FakeInvite(
        hash=invite_hash,
        chat_id=int(payload["id"]),
        admin_id=int(record["admin_id"]),
        date=parse_date(record["date"]),
        title=record.get("title"),
        request_needed=bool(record["request_needed"]),
        expire_date=parse_date(record["expire_date"]) if record.get("expire_date") else None,
        usage_limit=record.get("usage_limit"),
        usage=int(record["usage"]),
        requested=sum(1 for item in payload["requests"].values() if item.get("invite_hash") == invite_hash),
        revoked=bool(record["revoked"]),
    )
