"""Filesystem-backed Telegram simulator with several accounts, for development, demos and multi-process tests."""

from bento.adapters.fake_telegram.account import FakeTelegramAccount
from bento.adapters.fake_telegram.chats import FakeTelegramChats
from bento.adapters.fake_telegram.cloud import FakeTelegramCloud
from bento.adapters.fake_telegram.model import (
    ChatRole,
    DocumentUpload,
    FakeAdminRights,
    FakeInvite,
    FakeInviteCheck,
    FakeInviteImporter,
    FakeParticipant,
    FakePerson,
)
from bento.adapters.fake_telegram.options import FAKE_LOGIN_CODE, FAKE_PASSWORD, FakeTelegramOptions
from bento.adapters.fake_telegram.parts import FakeRemotePartStore
from bento.adapters.fake_telegram.people import DEFAULT_USER_ID, FAKE_USER, SEEDED_PEOPLE
from bento.adapters.fake_telegram.session import FakeTelegramSession
from bento.adapters.fake_telegram.transport import FakeVaultTransport

__all__ = [
    "DEFAULT_USER_ID",
    "FAKE_LOGIN_CODE",
    "FAKE_PASSWORD",
    "FAKE_USER",
    "SEEDED_PEOPLE",
    "ChatRole",
    "DocumentUpload",
    "FakeAdminRights",
    "FakeInvite",
    "FakeInviteCheck",
    "FakeInviteImporter",
    "FakeParticipant",
    "FakePerson",
    "FakeRemotePartStore",
    "FakeTelegramAccount",
    "FakeTelegramChats",
    "FakeTelegramCloud",
    "FakeTelegramOptions",
    "FakeTelegramSession",
    "FakeVaultTransport",
]
