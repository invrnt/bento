"""The fake cloud's accounts: seeded people, `cloud.json` upgrades and account lookups.

`cloud.json` version 1 (one implicit account) is upgraded in memory on every read and persisted by the next write
(`FakeTelegramCloud.ensure_ready` writes it at once): version 1's account becomes `ana`, its folders become Ana's,
and its authorizations and login tokens become Ana's.
"""

from __future__ import annotations

import re
from datetime import UTC, datetime, timedelta
from typing import Any

from bento.adapters.fake_telegram.model import FakePerson
from bento.domain.account import TelegramAccount

CLOUD_VERSION = 2
DEFAULT_USER_ID = 777000001
# Owner of channels created with `creator=False` (someone else's channel the default account follows).
EXTERNAL_CREATOR_ID = 777000999
PHONE_AUTHORIZATION_ID = "auth_phone"
_FIRST_ADDED_USER_ID = 777000101
_SEED_DATE = datetime(2026, 9, 1, 10, 0, tzinfo=UTC)

SEEDED_PEOPLE: tuple[FakePerson, ...] = (
    FakePerson(
        user_id=DEFAULT_USER_ID,
        short="ana",
        name="Ana Demo",
        username="anademo",
        phone="+573000000001",
        contacts=(777000002, 777000003),
    ),
    FakePerson(
        user_id=777000002,
        short="carlos",
        name="Carlos Ruiz",
        username="carlosruiz",
        phone="+573000000002",
        contacts=(DEFAULT_USER_ID, 777000003),
    ),
    FakePerson(
        user_id=777000003,
        short="beto",
        name="Beto Gómez",
        username="betogomez",
        phone="+573000000003",
        contacts=(DEFAULT_USER_ID,),
    ),
    FakePerson(
        user_id=777000004,
        short="dani",
        name="Dani Torres",
        username="danitorres",
        phone="+573000000004",
        contacts=(),
        photo=False,
    ),
)
_PHONE_DEVICES = {
    DEFAULT_USER_ID: ("Pixel 8", "Android 15", "Telegram Android 11.4"),
    777000002: ("iPhone 15", "iOS 18.1", "Telegram iOS 11.4"),
    777000003: ("Galaxy A54", "Android 14", "Telegram Android 11.4"),
    777000004: ("Moto G84", "Android 14", "Telegram Android 11.4"),
}

FAKE_USER = TelegramAccount(
    user_id=DEFAULT_USER_ID,
    display_name="Ana Demo",
    username="anademo",
    phone_masked="+57 ••• ••• 01",
    premium=False,
)


def phone_authorization_id(user_id: int) -> str:
    """The simulated phone of each account (it approves that account's QR logins)."""
    return PHONE_AUTHORIZATION_ID if user_id == DEFAULT_USER_ID else f"{PHONE_AUTHORIZATION_ID}_{user_id}"


def person_json(person: FakePerson) -> dict[str, Any]:
    return {
        "short": person.short,
        "name": person.name,
        "username": person.username,
        "phone": person.phone,
        "contacts": list(person.contacts),
        "photo": person.photo,
        "folders": {},
    }


def person_from_json(user_id: int, payload: dict[str, Any]) -> FakePerson:
    return FakePerson(
        user_id=user_id,
        short=str(payload["short"]),
        name=str(payload["name"]),
        username=str(payload.get("username") or ""),
        phone=str(payload.get("phone") or ""),
        contacts=tuple(int(item) for item in payload.get("contacts") or ()),
        photo=bool(payload.get("photo", True)),
    )


def account_of(person: FakePerson) -> TelegramAccount:
    if person.user_id == DEFAULT_USER_ID:
        return FAKE_USER
    digits = digits_of(person.phone)
    return TelegramAccount(
        user_id=person.user_id,
        display_name=person.name,
        username=person.username or None,
        phone_masked=f"+{digits[:2]} ••• ••• {digits[-2:]}" if len(digits) >= 4 else None,
        premium=False,
    )


def phone_authorization(user_id: int) -> dict[str, Any]:
    device_model, platform, app_name = _PHONE_DEVICES.get(user_id, ("Pixel 7", "Android 14", "Telegram Android 11.4"))
    return {
        "id": phone_authorization_id(user_id),
        "hash": 5_550_000_000_000_000 + (user_id % 1_000_000),
        "device_model": device_model,
        "platform": platform,
        "app_name": app_name,
        "created_at": (_SEED_DATE - timedelta(days=400)).isoformat(),
        "last_active_at": _SEED_DATE.isoformat(),
        "user_id": user_id,
    }


def new_state() -> dict[str, Any]:
    return {
        "version": CLOUD_VERSION,
        "accounts": {str(person.user_id): person_json(person) for person in SEEDED_PEOPLE},
        "authorizations": [phone_authorization(person.user_id) for person in SEEDED_PEOPLE],
        "login_tokens": {},
        "invites": {},
        "next_channel_seq": 1,
        "next_user_seq": 0,
    }


def upgrade_state(state: dict[str, Any]) -> bool:
    """Bring a `cloud.json` payload to the current version in place; True when it changed."""
    if int(state.get("version", 1)) >= CLOUD_VERSION:
        return False
    accounts = {str(person.user_id): person_json(person) for person in SEEDED_PEOPLE}
    accounts[str(DEFAULT_USER_ID)]["folders"] = dict(state.pop("folders", None) or {})
    state.pop("user_id", None)
    authorizations = list(state.get("authorizations") or ())
    for record in authorizations:
        record.setdefault("user_id", DEFAULT_USER_ID)
    known = {record["id"] for record in authorizations}
    authorizations.extend(
        phone_authorization(person.user_id)
        for person in SEEDED_PEOPLE
        if person.user_id != DEFAULT_USER_ID and phone_authorization_id(person.user_id) not in known
    )
    for record in (state.get("login_tokens") or {}).values():
        record.setdefault("user_id", DEFAULT_USER_ID)
    state.update(
        {
            "version": CLOUD_VERSION,
            "accounts": accounts,
            "authorizations": authorizations,
            "login_tokens": dict(state.get("login_tokens") or {}),
            "invites": {},
            "next_channel_seq": int(state.get("next_channel_seq", 1)),
            "next_user_seq": 0,
        }
    )
    return True


def next_user_id(state: dict[str, Any]) -> int:
    sequence = int(state.get("next_user_seq", 0))
    state["next_user_seq"] = sequence + 1
    return _FIRST_ADDED_USER_ID + sequence


def digits_of(value: str) -> str:
    return re.sub(r"\D", "", value)


def normalize_short(value: str) -> str:
    return value.strip().casefold()
