"""Filesystem-backed simulation of Telegram with several accounts, shared by every Bento instance using the directory.

Layout: `cloud.json` (accounts with their contacts and chat folders, authorizations, login tokens, the invite-link
index, id counters) and `chats/<dir>/chat.json` (metadata, members, invite links, join requests and the message log)
with documents in `chats/<dir>/docs/<message_id>.bin`. Groups and channels (negative ids) are one directory each;
private chats (positive ids: Saved Messages and one-to-one chats) are per account, because their id is the peer's
user id: the default account keeps `chats/<id>`, any other account uses `chats/u<user_id>_<id>`.

Every operation acts as one account, the `actor` keyword (default: the default account, "Ana Demo"), and is checked
like Telegram checks it (membership, admin rights). Rejections raise `StorageUnavailableError("telegram")` with the
RPC error name as `details.reason`, which is what the MTProto adapter makes of the same Telegram errors.
Every mutation holds the exclusive `.lock`; every file is replaced atomically, so readers never lock.
"""

from __future__ import annotations

import base64
import mimetypes
import secrets
import shutil
import threading
import time
from collections.abc import Callable, Iterable, Iterator
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

from bento.adapters.fake_telegram import chatstate, media, people, store
from bento.adapters.fake_telegram.chatstate import parse_date
from bento.adapters.fake_telegram.membership import ChannelMembership
from bento.adapters.fake_telegram.model import (
    CHAT_ADMIN_REQUIRED,
    MESSAGE_AUTHOR_REQUIRED,
    MESSAGE_DELETE_FORBIDDEN,
    ChatRole,
    DocumentUpload,
    FakeAdminRights,
    FakeAuthorization,
    FakeChat,
    FakeInvite,
    FakeInviteCheck,
    FakeInviteImporter,
    FakeLoginToken,
    FakeMedia,
    FakeMessage,
    FakeParticipant,
    FakePerson,
    encode_token,
    missing_remote,
    telegram_error,
)
from bento.adapters.fake_telegram.options import FakeTelegramOptions
from bento.adapters.fake_telegram.people import (
    DEFAULT_USER_ID,
    FAKE_USER,
    PHONE_AUTHORIZATION_ID,
    phone_authorization_id,
)
from bento.domain.account import TelegramAccount
from bento.domain.errors import TelegramAccountError, ValidationFailedError
from bento.domain.telegram import TelegramChatKind, TelegramMediaKind

__all__ = [
    "FAKE_USER",
    "PHONE_AUTHORIZATION_ID",
    "ChatRole",
    "DocumentUpload",
    "FakeAdminRights",
    "FakeAuthorization",
    "FakeChat",
    "FakeInvite",
    "FakeInviteCheck",
    "FakeInviteImporter",
    "FakeLoginToken",
    "FakeMedia",
    "FakeMessage",
    "FakeParticipant",
    "FakePerson",
    "FakeTelegramCloud",
    "encode_token",
    "media_kind_for",
    "missing_remote",
]

MAX_TEXT_CHARS = 4096
MAX_CAPTION_CHARS = 1024
MAX_DOCUMENT_BYTES = 2000 * 1024 * 1024
_CHANNEL_ID_BASE = 1_001_000_000_000
_LOGIN_TOKEN_GRACE = timedelta(minutes=5)
_SEED_DATE = datetime(2026, 9, 1, 10, 0, tzinfo=UTC)
FAULT_KINDS = frozenset({"flood_wait", "network"})
_PALETTE = [(244, 162, 97), (231, 111, 81), (42, 157, 143), (38, 70, 83), (233, 196, 106)]
_AVATAR_COLORS = [(42, 157, 143), (233, 196, 106), (244, 162, 97), (231, 111, 81)]
_CARLOS = 777000002
_BETO = 777000003
_FAMILY_GROUP_ID = -400000001


def media_kind_for(mime_type: str) -> TelegramMediaKind:
    family = mime_type.split("/", 1)[0]
    return {
        "image": TelegramMediaKind.PHOTO,
        "video": TelegramMediaKind.VIDEO,
        "audio": TelegramMediaKind.AUDIO,
    }.get(family, TelegramMediaKind.DOCUMENT)


class FakeTelegramCloud(ChannelMembership):
    def __init__(self, root: Path | str, *, clock: Callable[[], float] = time.time) -> None:
        self.root = Path(root)
        self._clock = clock
        self._lock = store.FileLock(self.root / ".lock")
        self._local = threading.local()
        self._ready = False

    # Infrastructure

    def now(self) -> datetime:
        return datetime.fromtimestamp(self._clock(), UTC)

    @contextmanager
    def locked(self) -> Iterator[None]:
        """Exclusive across processes and threads; re-entrant within a thread."""
        self.ensure_ready()
        with self._lock.hold():
            yield

    def ensure_ready(self) -> None:
        """Seed a new directory, or persist the upgrade of one written by the single-account simulator."""
        if self._ready or getattr(self._local, "seeding", False):
            return
        with self._lock.hold():
            state = store.read_json(self._cloud_path)
            self._local.seeding = True
            try:
                if state is None:
                    self._seed()
                elif people.upgrade_state(state):
                    for person in people.SEEDED_PEOPLE:
                        self._ensure_saved_chat(person.user_id)
                    self._write_cloud(state)
            finally:
                self._local.seeding = False
        self._ready = True

    def chat_log_path(self, chat_id: int, *, actor: int | None = None) -> Path:
        return self._chat_dir(chat_id, self._actor(actor)) / "chat.json"

    def chat_signature(self, chat_id: int, *, actor: int | None = None) -> tuple[int, int, int] | None:
        """Changes whenever the chat changes, join requests included (cheap activity check; works remotely too)."""
        signature = store.stat_signature(self.chat_log_path(chat_id, actor=actor))
        return None if signature is None else (signature[0], signature[1], signature[2])

    def document_path(self, chat_id: int, message_id: int, *, actor: int | None = None) -> Path:
        viewer = self._actor(actor)
        message = self.message(chat_id, message_id, actor=viewer)
        if message is None or message.media is None:
            raise missing_remote()
        path = self._document_file(chat_id, message_id, viewer)
        if not path.is_file():
            raise missing_remote()
        return path

    # Accounts

    @property
    def user(self) -> TelegramAccount:
        """The default account (kept for single-account callers)."""
        return FAKE_USER

    def people(self) -> tuple[FakePerson, ...]:
        accounts = self._read_cloud()["accounts"]
        return tuple(people.person_from_json(int(key), value) for key, value in accounts.items())

    def person(self, user_id: int) -> FakePerson:
        record = self._read_cloud()["accounts"].get(str(int(user_id)))
        if record is None:
            raise ValidationFailedError("Unknown fake Telegram account", {"account": str(user_id)})
        return people.person_from_json(int(user_id), record)

    def account(self, user_id: int | None = None) -> TelegramAccount:
        return people.account_of(self.person(self._actor(user_id)))

    def resolve_account(self, ref: str | int | None) -> int:
        """A user id from an id, a short name (`ana`, `carlos`, `beto`, `dani`) or a username; empty: default."""
        text = "" if ref is None else str(ref).strip()
        if not text:
            return DEFAULT_USER_ID
        accounts = self._read_cloud()["accounts"]
        if text.lstrip("-").isdigit() and text in accounts:
            return int(text)
        needle = people.normalize_short(text).lstrip("@")
        for key, record in accounts.items():
            if needle in {
                people.normalize_short(record["short"]),
                people.normalize_short(record.get("username") or ""),
            }:
                return int(key)
        raise ValidationFailedError("Unknown fake Telegram account", {"account": text})

    def account_for_phone(self, phone: str) -> int | None:
        digits = people.digits_of(phone)
        for key, record in self._read_cloud()["accounts"].items():
            if digits and people.digits_of(record.get("phone") or "") == digits:
                return int(key)
        return None

    def add_account(
        self,
        short: str,
        *,
        name: str | None = None,
        username: str | None = None,
        phone: str | None = None,
        contacts: Iterable[int] = (),
        photo: bool = True,
    ) -> FakePerson:
        """Another person (idempotent by `short`): a Saved Messages chat and a phone that approves its QR logins."""
        key = people.normalize_short(short)
        if not key or not key.replace("-", "").replace("_", "").isalnum():
            raise ValidationFailedError("Fake account names are short words", {"account": short})
        with self.locked():
            state = self._read_cloud()
            for user_id, record in state["accounts"].items():
                if people.normalize_short(record["short"]) == key:
                    return people.person_from_json(int(user_id), record)
            user_id = people.next_user_id(state)
            person = FakePerson(
                user_id=user_id,
                short=key,
                name=name or key.capitalize(),
                username=username or key,
                phone=phone or f"+57301{user_id % 10_000_000:07d}",
                contacts=tuple(int(item) for item in contacts),
                photo=photo,
            )
            state["accounts"][str(user_id)] = people.person_json(person)
            state["authorizations"].append(people.phone_authorization(user_id))
            self._ensure_saved_chat(user_id, name=person.name)
            self._write_cloud(state)
            return person

    def add_contact(self, user_id: int, contact_id: int) -> None:
        """`contact_id` becomes one of `user_id`'s contacts (one way, like Telegram)."""
        with self.locked():
            state = self._read_cloud()
            self.person(contact_id)
            record = state["accounts"].get(str(user_id))
            if record is None:
                raise ValidationFailedError("Unknown fake Telegram account", {"account": str(user_id)})
            if int(contact_id) not in record["contacts"]:
                record["contacts"].append(int(contact_id))
                self._write_cloud(state)

    def profile_photo(self, user_id: int | None = None) -> bytes | None:
        """A small JPEG for accounts with a photo, None otherwise."""
        person = self.person(self._actor(user_id))
        if not person.photo:
            return None
        shift = (person.user_id - DEFAULT_USER_ID) % len(_AVATAR_COLORS)
        return media.jpeg_bytes(96, 96, _AVATAR_COLORS[shift:] + _AVATAR_COLORS[:shift])

    # Authorizations

    def authorizations(self, *, user_id: int | None = None) -> tuple[FakeAuthorization, ...]:
        """The sessions of one account (default: the default account)."""
        owner = self._actor(user_id)
        records = self._read_cloud()["authorizations"]
        return tuple(_authorization_from_json(item) for item in records if int(item["user_id"]) == owner)

    def authorization(self, authorization_id: str) -> FakeAuthorization | None:
        record = next((item for item in self._read_cloud()["authorizations"] if item["id"] == authorization_id), None)
        return _authorization_from_json(record) if record is not None else None

    def create_authorization(self, options: FakeTelegramOptions, *, user_id: int | None = None) -> FakeAuthorization:
        """A new session of `user_id`, or of the account `options.account` names."""
        owner = int(user_id) if user_id is not None else self.resolve_account(options.account)
        with self.locked():
            state = self._read_cloud()
            self.person(owner)
            record = self._new_authorization(state, options, owner)
            self._write_cloud(state)
            return _authorization_from_json(record)

    def remove_authorization(
        self,
        *,
        authorization_id: str | None = None,
        authorization_hash: int | None = None,
        user_id: int | None = None,
    ) -> FakeAuthorization | None:
        """By id, or by hash; with `user_id` only that account's sessions match."""
        with self.locked():
            state = self._read_cloud()
            for index, item in enumerate(state["authorizations"]):
                if user_id is not None and int(item["user_id"]) != int(user_id):
                    continue
                if item["id"] == authorization_id or (authorization_hash and item["hash"] == authorization_hash):
                    removed = state["authorizations"].pop(index)
                    self._write_cloud(state)
                    return _authorization_from_json(removed)
            return None

    def touch_authorization(self, authorization_id: str) -> None:
        with self.locked():
            state = self._read_cloud()
            for item in state["authorizations"]:
                if item["id"] == authorization_id:
                    item["last_active_at"] = self.now().isoformat()
                    self._write_cloud(state)
                    return

    def issue_login_token(self, options: FakeTelegramOptions) -> FakeLoginToken:
        """A QR token; the phone of `options.account` is the one that approves it automatically."""
        with self.locked():
            state = self._read_cloud()
            requested = self.resolve_account(options.account)
            now = self.now()
            tokens = state["login_tokens"]
            for key in [
                key for key, item in tokens.items() if parse_date(item["expires_at"]) + _LOGIN_TOKEN_GRACE < now
            ]:
                del tokens[key]
            token = secrets.token_bytes(32)
            tokens[encode_token(token)] = {
                "created_at": now.isoformat(),
                "expires_at": (now + timedelta(seconds=options.qr_ttl_seconds)).isoformat(),
                "approved_authorization_id": None,
                "device_model": options.device_model,
                "platform": options.platform,
                "app_name": options.app_name,
                "user_id": requested,
            }
            self._write_cloud(state)
            return _login_token_from_json(token, tokens[encode_token(token)])

    def login_token(self, token: bytes) -> FakeLoginToken | None:
        record = self._read_cloud()["login_tokens"].get(encode_token(token))
        return _login_token_from_json(token, record) if record is not None else None

    def approve_login_token(self, token: bytes, approver_id: str) -> FakeAuthorization:
        """`auth.acceptLoginToken`: the new authorization belongs to the approving session's account."""
        with self.locked():
            state = self._read_cloud()
            record = state["login_tokens"].get(encode_token(token))
            approver = _approver_account(state, approver_id)
            if approver is None:
                raise TelegramAccountError("telegram_not_authorized", "This device is not signed in to Telegram")
            if record is None:
                raise _login_token_error("invalid")
            if record["approved_authorization_id"] is not None:
                raise _login_token_error("already_accepted")
            if parse_date(record["expires_at"]) <= self.now():
                raise _login_token_error("expired")
            authorization = self._new_authorization(
                state,
                FakeTelegramOptions(
                    device_model=record["device_model"], platform=record["platform"], app_name=record["app_name"]
                ),
                approver,
            )
            record["approved_authorization_id"] = authorization["id"]
            self._write_cloud(state)
            return _authorization_from_json(authorization)

    def approve_pending_logins(self) -> int:
        """What each account's phone does when scanning every QR currently shown for it (dev route)."""
        with self.locked():
            now = self.now()
            pending = [
                (token, int(record.get("user_id", DEFAULT_USER_ID)))
                for token, record in self._read_cloud()["login_tokens"].items()
                if record["approved_authorization_id"] is None and parse_date(record["expires_at"]) > now
            ]
            for token, user_id in pending:
                self.approve_login_token(_decode_token(token), phone_authorization_id(user_id))
            return len(pending)

    def claim_login_token(self, token: bytes) -> str | None:
        """Consume an approved token and return the authorization it created."""
        with self.locked():
            state = self._read_cloud()
            key = encode_token(token)
            record = state["login_tokens"].get(key)
            if record is None or record["approved_authorization_id"] is None:
                return None
            del state["login_tokens"][key]
            self._write_cloud(state)
            return str(record["approved_authorization_id"])

    def discard_login_token(self, token: bytes) -> None:
        with self.locked():
            state = self._read_cloud()
            if state["login_tokens"].pop(encode_token(token), None) is not None:
                self._write_cloud(state)

    # Chats and channels

    def dialogs(self, *, actor: int | None = None) -> tuple[FakeChat, ...]:
        """The chats `actor` is in: its own private chats, and groups and channels it is a member of."""
        viewer = self._actor(actor)
        self.ensure_ready()
        chats_dir = self.root / "chats"
        result: list[FakeChat] = []
        for directory in sorted(chats_dir.iterdir()) if chats_dir.is_dir() else ():
            if not directory.name.startswith("-") and not _own_private_dir(directory, viewer):
                continue
            payload = _load(directory / "chat.json")
            if payload is None or payload.get("deleted") or chatstate.member(payload, viewer) is None:
                continue
            result.append(chatstate.chat_view(payload, viewer))
        return tuple(result)

    def chat(self, chat_id: int, *, actor: int | None = None) -> FakeChat:
        return self.read_chat(chat_id, actor=actor)[0]

    def read_chat(self, chat_id: int, *, actor: int | None = None) -> tuple[FakeChat, tuple[FakeMessage, ...]]:
        """One consistent snapshot of a chat and its messages in ascending id order."""
        viewer = self._actor(actor)
        payload = self._visible_payload(chat_id, viewer)
        messages = tuple(chatstate.message_view(item) for item in payload["messages"])
        return chatstate.chat_view(payload, viewer), messages

    def message(self, chat_id: int, message_id: int, *, actor: int | None = None) -> FakeMessage | None:
        return next((item for item in self.read_chat(chat_id, actor=actor)[1] if item.id == message_id), None)

    def last_message_id(self, chat_id: int, *, actor: int | None = None) -> int:
        return self.chat(chat_id, actor=actor).last_message_id

    def create_channel(
        self, title: str, about: str = "", *, creator: bool = True, actor: int | None = None
    ) -> FakeChat:
        """A broadcast channel `actor` creates; with `creator=False` someone else's channel `actor` follows."""
        viewer = self._actor(actor)
        with self.locked():
            state = self._read_cloud()
            sequence = int(state["next_channel_seq"])
            state["next_channel_seq"] = sequence + 1
            chat_id = -(_CHANNEL_ID_BASE + sequence)
            owner = viewer if creator else people.EXTERNAL_CREATOR_ID
            others = {} if creator else {viewer: ChatRole.SUBSCRIBER}
            self._write_chat(
                chatstate.new_chat(
                    chat_id, TelegramChatKind.CHANNEL, title, about=about, owner=owner, members=others, date=self.now()
                )
            )
            self._write_cloud(state)
            return self.chat(chat_id, actor=viewer)

    def update_chat(
        self, chat_id: int, *, muted: bool | None = None, archived: bool | None = None, actor: int | None = None
    ) -> FakeChat:
        """Mute or archive the chat for `actor` only."""
        viewer = self._actor(actor)
        with self.locked():
            payload = self._visible_payload(chat_id, viewer)
            view = payload["views"].setdefault(str(viewer), {"muted": False, "archived": False})
            if muted is not None:
                view["muted"] = muted
            if archived is not None:
                view["archived"] = archived
            self._write_chat(payload)
            return chatstate.chat_view(payload, viewer)

    def add_to_folder(self, title: str, chat_ids: Iterable[int], *, actor: int | None = None) -> None:
        viewer = self._actor(actor)
        with self.locked():
            state = self._read_cloud()
            folders = self._account_record(state, viewer)["folders"]
            members = folders.setdefault(title, [])
            members.extend(chat_id for chat_id in chat_ids if chat_id not in members)
            self._write_cloud(state)

    def folders(self, *, actor: int | None = None) -> dict[str, tuple[int, ...]]:
        record = self._account_record(self._read_cloud(), self._actor(actor))
        return {title: tuple(ids) for title, ids in record["folders"].items()}

    def post_message(
        self,
        chat_id: int,
        *,
        text: str | None = None,
        document: DocumentUpload | None = None,
        pin: bool = False,
        date: datetime | None = None,
        actor: int | None = None,
    ) -> FakeMessage:
        """Broadcast channels accept posts from the creator and admins with `post`; pinning also needs `edit`."""
        viewer = self._actor(actor)

        def check(payload: dict[str, Any]) -> None:
            chatstate.require_post(payload, viewer)
            if pin and not chatstate.can_pin(payload, viewer):
                raise telegram_error(CHAT_ADMIN_REQUIRED)

        return self._insert_message(
            chat_id, viewer, from_id=viewer, text=text, document=document, pin=pin, date=date, check=check
        )

    def edit_message(
        self,
        chat_id: int,
        message_id: int,
        *,
        text: str | None = None,
        document: DocumentUpload | None = None,
        actor: int | None = None,
    ) -> FakeMessage:
        """Replace a message's text and/or document: its author, or a channel admin with `edit`.

        Bento never edits Sync messages; tests use this to play a removed device that still has a session.
        """
        viewer = self._actor(actor)
        if text is not None and len(text) > (MAX_CAPTION_CHARS if document else MAX_TEXT_CHARS):
            raise ValidationFailedError("Telegram message is too long", {"length": len(text)})
        staged = self._stage(document) if document is not None else None
        try:
            with self.locked():
                payload = self._visible_payload(chat_id, viewer)
                record = next((item for item in payload["messages"] if item["id"] == message_id), None)
                if record is None:
                    raise missing_remote()
                if not chatstate.can_edit_message(payload, viewer, record):
                    raise telegram_error(MESSAGE_AUTHOR_REQUIRED)
                if text is not None:
                    record["text"] = text
                if document is not None and staged is not None:
                    record["media"] = _media_record(document, staged)
                    store.replace(staged, self._document_file(chat_id, message_id, viewer))
                record["edit_date"] = self.now().isoformat()
                self._write_chat(payload)
                return chatstate.message_view(record)
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)

    def delete_messages(self, chat_id: int, message_ids: Iterable[int], *, actor: int | None = None) -> int:
        """All or nothing: one message `actor` may not delete fails the call with `MESSAGE_DELETE_FORBIDDEN`."""
        viewer = self._actor(actor)
        targets = set(message_ids)
        with self.locked():
            payload = self._visible_payload(chat_id, viewer)
            removed = [item for item in payload["messages"] if item["id"] in targets]
            if not removed:
                return 0
            if not all(chatstate.can_delete_message(payload, viewer, item) for item in removed):
                raise telegram_error(MESSAGE_DELETE_FORBIDDEN)
            payload["messages"] = [item for item in payload["messages"] if item["id"] not in targets]
            if payload.get("pinned_message_id") in targets:
                payload["pinned_message_id"] = None
            self._write_chat(payload)
        for item in removed:
            self._document_file(chat_id, int(item["id"]), viewer).unlink(missing_ok=True)
        return len(removed)

    def pin_message(self, chat_id: int, message_id: int | None, *, actor: int | None = None) -> None:
        """Pin (or with None unpin); broadcast channels need the creator or `edit`."""
        viewer = self._actor(actor)
        with self.locked():
            payload = self._visible_payload(chat_id, viewer)
            if not chatstate.can_pin(payload, viewer):
                raise telegram_error(CHAT_ADMIN_REQUIRED)
            if message_id is not None and not any(item["id"] == message_id for item in payload["messages"]):
                raise missing_remote()
            payload["pinned_message_id"] = message_id
            self._write_chat(payload)

    def set_reaction(self, chat_id: int, message_id: int, emoji: str, *, actor: int | None = None) -> None:
        """`actor`'s reaction (one per account; an empty emoji removes it). Subscribers may react."""
        viewer = self._actor(actor)
        with self.locked():
            payload = self._visible_payload(chat_id, viewer)
            for item in payload["messages"]:
                if item["id"] == message_id:
                    reactions = item.setdefault("reactions", {})
                    reactions.pop(str(viewer), None)
                    if emoji:
                        reactions[str(viewer)] = emoji
                    self._write_chat(payload)
                    return
        raise missing_remote()

    # Fault injection (tests and manual UI checks)

    def inject_fault(self, kind: str, *, seconds: float) -> None:
        """Make every authorized call of every instance fail for `seconds`.

        `flood_wait` raises `TelegramFloodWaitError` with the remaining seconds; `network` raises
        `TelegramAccountError("telegram_network")`, like an unreachable Telegram.
        """
        if kind not in FAULT_KINDS:
            raise ValueError(f"Unknown fault kind: {kind}")
        self.ensure_ready()
        store.write_json(self._faults_path, {"kind": kind, "until": self._clock() + max(0.0, seconds)})

    def clear_fault(self) -> None:
        self._faults_path.unlink(missing_ok=True)

    def active_fault(self) -> tuple[str, float] | None:
        """`(kind, remaining_seconds)` while an injected fault lasts."""
        payload = store.read_json(self._faults_path)
        if payload is None:
            return None
        remaining = float(payload.get("until", 0)) - self._clock()
        kind = str(payload.get("kind", ""))
        return (kind, remaining) if remaining > 0 and kind in FAULT_KINDS else None

    # Internals

    @property
    def _cloud_path(self) -> Path:
        return self.root / "cloud.json"

    @property
    def _faults_path(self) -> Path:
        return self.root / "faults.json"

    @staticmethod
    def _actor(actor: int | None) -> int:
        return DEFAULT_USER_ID if actor is None else int(actor)

    def _chat_dir(self, chat_id: int, viewer: int) -> Path:
        if chat_id < 0 or viewer == DEFAULT_USER_ID:
            return self.root / "chats" / str(chat_id)
        return self.root / "chats" / f"u{viewer}_{chat_id}"

    def _document_file(self, chat_id: int, message_id: int, viewer: int) -> Path:
        return self._chat_dir(chat_id, viewer) / "docs" / f"{message_id}.bin"

    def _read_cloud(self) -> dict[str, Any]:
        self.ensure_ready()
        state = store.read_json(self._cloud_path)
        if state is None:
            raise missing_remote()
        people.upgrade_state(state)
        return state

    def _write_cloud(self, state: dict[str, Any]) -> None:
        store.write_json(self._cloud_path, state)

    @staticmethod
    def _account_record(state: dict[str, Any], user_id: int) -> dict[str, Any]:
        record = state["accounts"].get(str(user_id))
        if record is None:
            raise ValidationFailedError("Unknown fake Telegram account", {"account": str(user_id)})
        record.setdefault("folders", {})
        return record

    def _read_chat_payload(self, chat_id: int, viewer: int) -> dict[str, Any] | None:
        self.ensure_ready()
        return _load(self._chat_dir(chat_id, viewer) / "chat.json")

    def _visible_payload(self, chat_id: int, viewer: int) -> dict[str, Any]:
        return chatstate.require_visible(self._read_chat_payload(chat_id, viewer), viewer)

    def _write_chat(self, payload: dict[str, Any]) -> None:
        owner = int(payload.get("owner_id") or DEFAULT_USER_ID)
        store.write_json(self._chat_dir(int(payload["id"]), owner) / "chat.json", payload)

    def _remove_documents(self, chat_id: int) -> None:
        shutil.rmtree(self._chat_dir(chat_id, DEFAULT_USER_ID) / "docs", ignore_errors=True)

    def _stage(self, document: DocumentUpload) -> Path:
        staged = store.temp_path(self.root / "staging", ".upload")
        if isinstance(document.source, bytes):
            staged.write_bytes(document.source)
        else:
            store.copy_file(document.source, staged)
        if staged.stat().st_size > MAX_DOCUMENT_BYTES:
            staged.unlink(missing_ok=True)
            raise ValidationFailedError("Telegram documents are limited to 2000 MiB")
        return staged

    def _insert_message(
        self,
        chat_id: int,
        viewer: int,
        *,
        from_id: int,
        text: str | None,
        document: DocumentUpload | None,
        pin: bool = False,
        date: datetime | None = None,
        check: Callable[[dict[str, Any]], None] | None = None,
    ) -> FakeMessage:
        if text is not None and len(text) > (MAX_CAPTION_CHARS if document else MAX_TEXT_CHARS):
            raise ValidationFailedError("Telegram message is too long", {"length": len(text)})
        if text is None and document is None:
            raise ValidationFailedError("Telegram messages need text or a document")
        staged = self._stage(document) if document is not None else None
        try:
            with self.locked():
                if check is not None:
                    payload = self._visible_payload(chat_id, viewer)
                    check(payload)
                else:
                    payload = self._read_chat_payload(chat_id, viewer) or {}
                    if not payload:
                        raise missing_remote()
                message_id = int(payload["next_message_id"])
                payload["next_message_id"] = message_id + 1
                record: dict[str, Any] = {
                    "id": message_id,
                    "date": (date or self.now()).isoformat(),
                    "text": text,
                    "media": None,
                    "from_id": from_id,
                    "reactions": {},
                }
                if document is not None and staged is not None:
                    record["media"] = _media_record(document, staged)
                    store.replace(staged, self._document_file(chat_id, message_id, viewer))
                payload["messages"].append(record)
                if pin:
                    payload["pinned_message_id"] = message_id
                self._write_chat(payload)
                return chatstate.message_view(record)
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)

    def _new_authorization(self, state: dict[str, Any], options: FakeTelegramOptions, user_id: int) -> dict[str, Any]:
        now = self.now().isoformat()
        record = {
            "id": f"auth_{secrets.token_hex(12)}",
            "hash": secrets.randbits(62) + 1,
            "device_model": options.device_model,
            "platform": options.platform,
            "app_name": options.app_name,
            "created_at": now,
            "last_active_at": now,
            "user_id": int(user_id),
        }
        state["authorizations"].append(record)
        return record

    def _private_chat(self, owner: int, peer: int, kind: TelegramChatKind, title: str) -> dict[str, Any]:
        payload = chatstate.new_chat(peer, kind, title, owner=owner, date=_SEED_DATE)
        if owner != DEFAULT_USER_ID:
            payload["owner_id"] = owner
        return payload

    def _ensure_saved_chat(self, user_id: int, *, name: str | None = None) -> None:
        """Every account has Saved Messages (seeded or upgraded clouds, and added accounts)."""
        if (self._chat_dir(user_id, user_id) / "chat.json").is_file():
            return
        self._write_chat(self._private_chat(user_id, user_id, TelegramChatKind.SAVED, "Saved Messages"))
        if user_id != DEFAULT_USER_ID:
            greeting = f"Notas de {name or self._seed_name(user_id)}"
            self._insert_message(user_id, user_id, from_id=user_id, text=greeting, document=None, date=_SEED_DATE)

    @staticmethod
    def _seed_name(user_id: int) -> str:
        return next((person.name for person in people.SEEDED_PEOPLE if person.user_id == user_id), str(user_id))

    def _seed(self) -> None:
        """Seeded chats first, `cloud.json` last: its presence marks a complete directory."""
        ana = DEFAULT_USER_ID
        seeds: list[tuple[dict[str, Any], int, list[tuple[int, str | None, DocumentUpload | None]]]] = [
            (
                self._private_chat(ana, ana, TelegramChatKind.SAVED, "Saved Messages"),
                ana,
                [
                    (ana, "Lista de compras: pan, café, fruta", None),
                    (ana, None, DocumentUpload(media.pdf_bytes("Recibo de cafe - 12.500 COP"), "recibo-cafe.pdf")),
                    (ana, None, DocumentUpload(media.jpeg_bytes(96, 64, _PALETTE), "atardecer.jpg")),
                ],
            ),
            (
                self._private_chat(ana, _CARLOS, TelegramChatKind.USER, "Carlos Ruiz"),
                ana,
                [
                    (_CARLOS, "¡Mira las fotos del viaje!", None),
                    (_CARLOS, None, DocumentUpload(media.png_bytes(80, 48, _PALETTE[::-1]), "playa.png")),
                    (_CARLOS, "El video del paseo", DocumentUpload(media.mp4_bytes(), "paseo.mp4")),
                ],
            ),
            (
                chatstate.new_chat(
                    _FAMILY_GROUP_ID,
                    TelegramChatKind.GROUP,
                    "Familia",
                    owner=_CARLOS,
                    members={ana: ChatRole.SUBSCRIBER, _BETO: ChatRole.SUBSCRIBER},
                    date=_SEED_DATE,
                ),
                ana,
                [
                    (_CARLOS, None, DocumentUpload(media.jpeg_bytes(64, 64, _PALETTE[1:]), "cumpleanos.jpg")),
                    (_BETO, None, DocumentUpload(b"Turnos de la semana\n", "notas.txt")),
                ],
            ),
            (
                self._private_chat(_CARLOS, ana, TelegramChatKind.USER, "Ana Demo"),
                _CARLOS,
                [(_CARLOS, "¿Me pasas las fotos del paseo?", None)],
            ),
        ]
        for day, (payload, viewer, messages) in enumerate(seeds):
            self._write_chat(payload)
            for hour, (sender, text, document) in enumerate(messages):
                when = _SEED_DATE + timedelta(days=day, hours=hour)
                self._insert_message(
                    int(payload["id"]), viewer, from_id=sender, text=text, document=document, date=when
                )
        for person in people.SEEDED_PEOPLE:
            self._ensure_saved_chat(person.user_id)
        store.write_json(self._cloud_path, people.new_state())


def _load(path: Path) -> dict[str, Any] | None:
    payload = store.read_json(path)
    return chatstate.upgrade_chat(payload) if payload is not None else None


def _own_private_dir(directory: Path, viewer: int) -> bool:
    """Private chats of the default account are `chats/<id>`; other accounts' are `chats/u<user_id>_<id>`."""
    name = directory.name
    if viewer == DEFAULT_USER_ID:
        return not name.startswith("u")
    return name.startswith(f"u{viewer}_")


def _media_record(document: DocumentUpload, staged: Path) -> dict[str, Any]:
    mime_type = document.mime_type or _guess_mime(document.filename)
    return {
        "kind": (document.kind or media_kind_for(mime_type)).value,
        "filename": document.filename,
        "mime_type": mime_type,
        "size_bytes": staged.stat().st_size,
    }


def _approver_account(state: dict[str, Any], approver_id: str) -> int | None:
    """The account of an approving session. Simulated phones can always scan QR codes, even after their session
    was terminated from Bento."""
    for person_key in state["accounts"]:
        if approver_id == phone_authorization_id(int(person_key)):
            return int(person_key)
    record = next((item for item in state["authorizations"] if item["id"] == approver_id), None)
    return int(record["user_id"]) if record is not None else None


def _authorization_from_json(payload: dict[str, Any]) -> FakeAuthorization:
    return FakeAuthorization(
        id=str(payload["id"]),
        hash=int(payload["hash"]),
        device_model=str(payload["device_model"]),
        platform=str(payload["platform"]),
        app_name=str(payload["app_name"]),
        created_at=parse_date(payload["created_at"]),
        last_active_at=parse_date(payload["last_active_at"]),
        user_id=int(payload.get("user_id", DEFAULT_USER_ID)),
    )


def _login_token_from_json(token: bytes, payload: dict[str, Any]) -> FakeLoginToken:
    return FakeLoginToken(
        token=token,
        created_at=parse_date(payload["created_at"]),
        expires_at=parse_date(payload["expires_at"]),
        approved_authorization_id=payload.get("approved_authorization_id"),
    )


def _login_token_error(reason: str) -> TelegramAccountError:
    return TelegramAccountError(
        "telegram_login_expired", "The Telegram login token is no longer valid", {"reason": reason}
    )


def _decode_token(value: str) -> bytes:
    return base64.urlsafe_b64decode(value + "=" * (-len(value) % 4))


def _guess_mime(filename: str) -> str:
    return mimetypes.guess_type(filename)[0] or "application/octet-stream"
