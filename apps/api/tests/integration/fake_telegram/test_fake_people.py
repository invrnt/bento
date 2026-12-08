"""Several accounts in one fake cloud: people, sign-in per account, per-account views, legacy upgrade, remote proxy."""

from __future__ import annotations

import json
import threading
from collections.abc import Iterator
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

import pytest
from tests.integration.fake_telegram.support import Device, MemoryKeyStore, run, sign_in

from bento.adapters.fake_telegram import (
    FAKE_LOGIN_CODE,
    FAKE_USER,
    SEEDED_PEOPLE,
    ChatRole,
    DocumentUpload,
    FakeAdminRights,
    FakeInvite,
    FakeInviteCheck,
    FakeInviteImporter,
    FakeParticipant,
    FakePerson,
    FakeTelegramAccount,
    FakeTelegramCloud,
    FakeTelegramOptions,
    FakeTelegramSession,
)
from bento.adapters.fake_telegram.remote import RemoteFakeTelegramCloud, decode, encode, make_http_server
from bento.domain.account import LoginStep, TelegramAccount
from bento.domain.errors import StorageUnavailableError, TelegramAccountError, ValidationFailedError
from bento.domain.telegram import TelegramChat, TelegramChatKind
from bento.domain.vault import VaultChannelRole, VaultLayout, channel_about
from bento.infrastructure.runtime import create_fake_telegram_runtime
from bento.ports.key_store import TELEGRAM_SESSION

ANA = 777000001
CARLOS = 777000002
BETO = 777000003
DANI = 777000004
FAMILY_GROUP = -400000001
PHONES = {ANA: "+57 300 000 0001", CARLOS: "+57 300 000 0002", BETO: "+57 300 000 0003", DANI: "+57 300 000 0004"}


def account_device(directory: Path, name: str, account: str = "", **overrides: Any) -> Device:
    key_store = MemoryKeyStore()
    options = FakeTelegramOptions(
        device_model=name, platform="linux", app_name="Bento test", account=account, **overrides
    )
    return Device(runtime=create_fake_telegram_runtime(directory, key_store, options=options), key_store=key_store)


async def sign_in_as(device: Device, user_id: int) -> None:
    await device.runtime.account.start_phone_login(PHONES[user_id])
    status = await device.runtime.account.submit_code(FAKE_LOGIN_CODE)
    assert status.authorized and status.account is not None and status.account.user_id == user_id


def reason_of(error: pytest.ExceptionInfo[StorageUnavailableError]) -> object:
    return error.value.details.get("reason")


# 1. Accounts ------------------------------------------------------------------------------------------------------


def test_people_are_the_four_seeded_accounts(tmp_path: Path) -> None:
    cloud = FakeTelegramCloud(tmp_path)

    assert cloud.people() == SEEDED_PEOPLE
    assert [person.short for person in cloud.people()] == ["ana", "carlos", "beto", "dani"]
    assert [person.user_id for person in cloud.people()] == [ANA, CARLOS, BETO, DANI]
    assert cloud.person(ANA).name == "Ana Demo" and cloud.person(ANA).phone == "+573000000001"
    assert cloud.person(DANI).photo is False
    with pytest.raises(ValidationFailedError):
        cloud.person(123)


def test_resolve_account_by_short_name_username_or_id(tmp_path: Path) -> None:
    cloud = FakeTelegramCloud(tmp_path)

    for ref in ("carlos", "CARLOS", " carlos ", "@carlosruiz", "carlosruiz", "777000002", CARLOS):
        assert cloud.resolve_account(ref) == CARLOS
    assert cloud.resolve_account("beto") == BETO
    assert cloud.resolve_account("") == ANA
    assert cloud.resolve_account(None) == ANA
    for unknown in ("zoe", "999", "@nadie"):
        with pytest.raises(ValidationFailedError):
            cloud.resolve_account(unknown)


def test_account_gives_display_name_and_masked_phone(tmp_path: Path) -> None:
    cloud = FakeTelegramCloud(tmp_path)

    assert cloud.account(CARLOS) == TelegramAccount(
        user_id=CARLOS, display_name="Carlos Ruiz", username="carlosruiz", phone_masked="+57 ••• ••• 02"
    )
    assert cloud.account() == FAKE_USER
    assert cloud.account(ANA) == FAKE_USER
    assert cloud.user == FAKE_USER
    with pytest.raises(ValidationFailedError):
        cloud.account(777000777)


def test_add_account_is_idempotent_has_saved_messages_and_can_sign_in(tmp_path: Path) -> None:
    async def scenario() -> None:
        cloud = FakeTelegramCloud(tmp_path)
        zoe = cloud.add_account("zoe")

        assert zoe.user_id not in {person.user_id for person in SEEDED_PEOPLE}
        assert (zoe.short, zoe.name, zoe.username) == ("zoe", "Zoe", "zoe")
        assert cloud.add_account("ZOE") == zoe
        assert cloud.add_account("zoe", name="Otra") == zoe
        assert cloud.people()[-1] == zoe and len(cloud.people()) == 5
        assert cloud.resolve_account("zoe") == zoe.user_id
        dialogs = cloud.dialogs(actor=zoe.user_id)
        assert [(chat.id, chat.kind) for chat in dialogs] == [(zoe.user_id, TelegramChatKind.SAVED)]
        _, messages = cloud.read_chat(zoe.user_id, actor=zoe.user_id)
        assert [message.text for message in messages] == ["Notas de Zoe"]
        assert messages[0].from_id == zoe.user_id
        with pytest.raises(ValidationFailedError):
            cloud.add_account("no válido!")

        device = account_device(tmp_path, "zoe-desk")
        await device.runtime.account.start_phone_login(zoe.phone)
        status = await device.runtime.account.submit_code(FAKE_LOGIN_CODE)
        assert status.authorized and status.account is not None
        assert status.account.user_id == zoe.user_id and status.account.display_name == "Zoe"

        qr = account_device(tmp_path, "zoe-qr", account="zoe", auto_approve_seconds=0.0)
        approved = await qr.runtime.account.start_qr_login()
        assert approved.authorized and approved.account is not None and approved.account.user_id == zoe.user_id

    run(scenario())


def test_add_contact_is_one_way_and_idempotent(tmp_path: Path) -> None:
    cloud = FakeTelegramCloud(tmp_path)

    cloud.add_contact(DANI, ANA)
    cloud.add_contact(DANI, ANA)

    assert cloud.person(DANI).contacts == (ANA,)
    assert DANI not in cloud.person(ANA).contacts
    with pytest.raises(ValidationFailedError):
        cloud.add_contact(DANI, 777000777)
    with pytest.raises(ValidationFailedError):
        cloud.add_contact(777000777, ANA)


def test_profile_photo_is_a_jpeg_except_for_accounts_without_photo(tmp_path: Path) -> None:
    cloud = FakeTelegramCloud(tmp_path)

    ana, carlos = cloud.profile_photo(ANA), cloud.profile_photo(CARLOS)

    assert ana is not None and ana.startswith(b"\xff\xd8")
    assert carlos is not None and carlos.startswith(b"\xff\xd8")
    assert cloud.profile_photo() == ana
    assert cloud.profile_photo(DANI) is None


def test_options_read_the_account_from_the_environment() -> None:
    assert FakeTelegramOptions.from_environ({"BENTO_FAKE_TELEGRAM_ACCOUNT": "beto"}).account == "beto"
    assert FakeTelegramOptions.from_environ({"BENTO_FAKE_TELEGRAM_ACCOUNT": "  carlos "}).account == "carlos"
    assert FakeTelegramOptions.from_environ({}).account == ""
    assert FakeTelegramOptions().account == ""


# 2. Sign-in picks the account -------------------------------------------------------------------------------------


def test_qr_login_signs_in_to_the_configured_account(tmp_path: Path) -> None:
    async def scenario() -> None:
        carlos = account_device(tmp_path, "carlos-desk", account="carlos", auto_approve_seconds=0.0)

        status = await carlos.runtime.account.start_qr_login()

        assert status.authorized and status.account is not None and status.account.user_id == CARLOS
        later = await carlos.runtime.account.status()
        assert later.account is not None and later.account.user_id == CARLOS
        assert later.account.display_name == "Carlos Ruiz"

        dani = account_device(tmp_path, "dani-desk", account="dani", manual_login=True)
        pending = await dani.runtime.account.start_qr_login()
        assert pending.step == LoginStep.QR_PENDING
        assert isinstance(dani.runtime.account, FakeTelegramAccount)
        approved = await dani.runtime.account.approve_pending_login()
        assert approved.authorized and approved.account is not None and approved.account.user_id == DANI

    run(scenario())


def test_phone_login_signs_in_to_the_account_with_that_number(tmp_path: Path) -> None:
    async def scenario() -> None:
        beto = account_device(tmp_path, "beto-desk")
        await beto.runtime.account.start_phone_login("+57 300 000 0003")
        status = await beto.runtime.account.submit_code(FAKE_LOGIN_CODE)
        assert status.account is not None and status.account.user_id == BETO

        also_beto = account_device(tmp_path, "beto-laptop", account="carlos")
        await also_beto.runtime.account.start_phone_login("+573000000003")
        status = await also_beto.runtime.account.submit_code(FAKE_LOGIN_CODE)
        assert status.account is not None and status.account.user_id == BETO

        unknown = account_device(tmp_path, "dani-desk", account="dani")
        await unknown.runtime.account.start_phone_login("+57 311 555 0000")
        status = await unknown.runtime.account.submit_code(FAKE_LOGIN_CODE)
        assert status.account is not None and status.account.user_id == DANI

        default = account_device(tmp_path, "ana-desk")
        await default.runtime.account.start_phone_login("+57 311 555 0000")
        status = await default.runtime.account.submit_code(FAKE_LOGIN_CODE)
        assert status.account == FAKE_USER

    run(scenario())


def test_cloud_approval_signs_each_instance_in_to_the_account_it_asked_for(tmp_path: Path) -> None:
    async def scenario() -> None:
        devices = {
            ANA: account_device(tmp_path, "ana-desk", manual_login=True),
            CARLOS: account_device(tmp_path, "carlos-desk", account="carlos", manual_login=True),
            BETO: account_device(tmp_path, "beto-desk", account=str(BETO), manual_login=True),
        }
        for device in devices.values():
            assert (await device.runtime.account.start_qr_login()).step == LoginStep.QR_PENDING

        assert FakeTelegramCloud(tmp_path).approve_pending_logins() == 3
        assert FakeTelegramCloud(tmp_path).approve_pending_logins() == 0

        for user_id, device in devices.items():
            status = await device.runtime.account.status()
            assert status.authorized and status.account is not None and status.account.user_id == user_id
        cloud = FakeTelegramCloud(tmp_path)
        assert "carlos-desk" in {item.device_model for item in cloud.authorizations(user_id=CARLOS)}
        assert "carlos-desk" not in {item.device_model for item in cloud.authorizations()}

    run(scenario())


def test_accepting_a_login_token_signs_the_new_device_in_to_the_approvers_account(tmp_path: Path) -> None:
    async def scenario() -> None:
        host = account_device(tmp_path, "carlos-desk")
        await sign_in_as(host, CARLOS)
        guest = account_device(tmp_path, "guest", manual_login=True)
        pending = await guest.runtime.account.start_qr_login()
        assert pending.qr_token is not None

        accepted = await host.runtime.account.accept_login_token(pending.qr_token)

        assert accepted.device_model == "guest"
        status = await guest.runtime.account.status()
        assert status.authorized and status.account is not None and status.account.user_id == CARLOS
        carlos_sessions = {item.device_model for item in await host.runtime.account.list_authorizations()}
        assert carlos_sessions == {"carlos-desk", "guest", "iPhone 15"}
        assert "guest" not in {item.device_model for item in FakeTelegramCloud(tmp_path).authorizations()}

    run(scenario())


def test_session_actor_and_avatar_follow_the_signed_in_account(tmp_path: Path) -> None:
    async def scenario() -> None:
        cloud = FakeTelegramCloud(tmp_path)
        options = FakeTelegramOptions(device_model="carlos-desk", platform="linux", app_name="Bento test")
        session = FakeTelegramSession(cloud, MemoryKeyStore(), options)
        account = FakeTelegramAccount(session)
        assert await session.signed_in_user() is None
        assert await account.avatar_jpeg() is None
        with pytest.raises(TelegramAccountError):
            await session.actor()

        await account.start_phone_login(PHONES[CARLOS])
        assert (await account.submit_code(FAKE_LOGIN_CODE)).authorized

        assert await session.actor() == CARLOS
        assert await session.signed_in_user() == CARLOS
        avatar = await account.avatar_jpeg()
        assert avatar is not None and avatar == cloud.profile_photo(CARLOS) and avatar != cloud.profile_photo(ANA)
        own = await session.call_as(cloud.dialogs)
        assert {chat.id for chat in own} == {CARLOS, ANA, FAMILY_GROUP}

        dani = account_device(tmp_path, "dani-desk")
        await sign_in_as(dani, DANI)
        assert await dani.runtime.account.avatar_jpeg() is None

    run(scenario())


# 3. Authorizations per account ------------------------------------------------------------------------------------


def test_each_account_lists_and_terminates_only_its_own_sessions(tmp_path: Path) -> None:
    async def scenario() -> None:
        ana = account_device(tmp_path, "ana-desk")
        carlos = account_device(tmp_path, "carlos-desk")
        await sign_in(ana)
        await sign_in_as(carlos, CARLOS)
        cloud = FakeTelegramCloud(tmp_path)

        assert {item.device_model for item in await ana.runtime.account.list_authorizations()} == {
            "ana-desk",
            "Pixel 8",
        }
        assert {item.device_model for item in await carlos.runtime.account.list_authorizations()} == {
            "carlos-desk",
            "iPhone 15",
        }
        ana_hashes = [item.hash for item in cloud.authorizations(user_id=ANA)]
        for foreign in ana_hashes:
            with pytest.raises(TelegramAccountError) as refused:
                await carlos.runtime.account.terminate_authorization(foreign)
            assert refused.value.code == "telegram_authorization_not_found"

        assert (await ana.runtime.account.status()).authorized
        assert len(cloud.authorizations(user_id=ANA)) == 2

    run(scenario())


def test_cloud_authorizations_are_per_account_and_carry_the_user_id(tmp_path: Path) -> None:
    cloud = FakeTelegramCloud(tmp_path)
    carlos_desk = cloud.create_authorization(
        FakeTelegramOptions(device_model="carlos-desk", platform="linux", app_name="Bento test", account="carlos")
    )
    ana_desk = cloud.create_authorization(FakeTelegramOptions(device_model="ana-desk", platform="linux"))
    dani_desk = cloud.create_authorization(FakeTelegramOptions(device_model="dani-desk"), user_id=DANI)

    assert carlos_desk.user_id == CARLOS and ana_desk.user_id == ANA and dani_desk.user_id == DANI
    for user_id in (ANA, CARLOS, BETO, DANI):
        records = cloud.authorizations(user_id=user_id)
        assert records and all(item.user_id == user_id for item in records)
    assert {item.id for item in cloud.authorizations()} == {item.id for item in cloud.authorizations(user_id=ANA)}
    assert {item.device_model for item in cloud.authorizations(user_id=CARLOS)} == {"carlos-desk", "iPhone 15"}
    removed = cloud.remove_authorization(authorization_hash=carlos_desk.hash, user_id=ANA)
    assert removed is None and cloud.authorization(carlos_desk.id) is not None


# 4. Per-account dialogs -------------------------------------------------------------------------------------------


def test_each_account_has_its_own_dialogs(tmp_path: Path) -> None:
    async def scenario() -> None:
        ana = account_device(tmp_path, "ana-desk")
        carlos = account_device(tmp_path, "carlos-desk")
        await sign_in(ana)
        await sign_in_as(carlos, CARLOS)

        carlos_chats = await carlos.runtime.chats.list_chats()
        ana_chats = await ana.runtime.chats.list_chats()

        assert carlos_chats[0] == TelegramChat(id=CARLOS, title="Saved Messages", kind=TelegramChatKind.SAVED)
        assert TelegramChat(id=ANA, title="Ana Demo", kind=TelegramChatKind.USER) in carlos_chats
        assert TelegramChat(id=FAMILY_GROUP, title="Familia", kind=TelegramChatKind.GROUP) in carlos_chats
        assert "Carlos Ruiz" not in {chat.title for chat in carlos_chats}
        assert ana_chats[0] == TelegramChat(id=ANA, title="Saved Messages", kind=TelegramChatKind.SAVED)
        assert {chat.title for chat in ana_chats} == {"Saved Messages", "Carlos Ruiz", "Familia"}
        cloud = FakeTelegramCloud(tmp_path)
        assert [chat.kind for chat in cloud.dialogs(actor=DANI)] == [TelegramChatKind.SAVED]
        assert {chat.id for chat in cloud.dialogs(actor=BETO)} == {BETO, FAMILY_GROUP}

    run(scenario())


def test_each_account_sees_only_its_own_private_chats(tmp_path: Path) -> None:
    async def scenario() -> None:
        ana = account_device(tmp_path, "ana-desk")
        carlos = account_device(tmp_path, "carlos-desk")
        await sign_in(ana)
        await sign_in_as(carlos, CARLOS)
        cloud = FakeTelegramCloud(tmp_path)

        _, carlos_saved = cloud.read_chat(CARLOS, actor=CARLOS)
        _, ana_saved = cloud.read_chat(ANA)
        assert [message.text for message in carlos_saved] == ["Notas de Carlos Ruiz"]
        assert ana_saved[0].text == "Lista de compras: pan, café, fruta"
        assert {item.filename for item in await ana.runtime.chats.list_media(ANA)} == {
            "atardecer.jpg",
            "recibo-cafe.pdf",
        }
        assert await carlos.runtime.chats.list_media(CARLOS) == ()

        with_ana, messages = cloud.read_chat(ANA, actor=CARLOS)
        assert (with_ana.title, with_ana.kind) == ("Ana Demo", TelegramChatKind.USER)
        assert [message.text for message in messages] == ["¿Me pasas las fotos del paseo?"]
        assert cloud.chat(CARLOS).title == "Carlos Ruiz"
        assert cloud.chat(CARLOS, actor=CARLOS).title == "Saved Messages"

        await carlos.runtime.chats.send_file(ANA, _write(tmp_path / "nota.txt", b"de Carlos"), filename="nota.txt")
        assert [item.filename for item in await carlos.runtime.chats.list_media(ANA)] == ["nota.txt"]
        assert "nota.txt" not in {item.filename for item in await ana.runtime.chats.list_media(ANA)}

    run(scenario())


def test_vaults_belong_to_the_account_that_created_them(tmp_path: Path) -> None:
    async def scenario() -> None:
        ana = account_device(tmp_path, "ana-desk")
        carlos = account_device(tmp_path, "carlos-desk")
        await sign_in(ana)
        await sign_in_as(carlos, CARLOS)
        cloud = FakeTelegramCloud(tmp_path)

        layout = await carlos.runtime.transport.create_vault("vlt_carlos")

        assert await carlos.runtime.transport.find_vaults() == (layout,)
        assert await ana.runtime.transport.find_vaults() == ()
        channel_ids = {layout.channel_id(role) for role in VaultChannelRole}
        for role in VaultChannelRole:
            chat = cloud.chat(layout.channel_id(role), actor=CARLOS)
            assert chat.creator and chat.role == ChatRole.CREATOR and chat.muted
            assert chat.archived is (role != VaultChannelRole.INBOX)
        assert set(cloud.folders(actor=CARLOS)["Bento"]) == channel_ids
        assert cloud.folders() == {}
        with pytest.raises(StorageUnavailableError) as hidden:
            cloud.chat(layout.files_channel_id)
        assert reason_of(hidden) == "CHANNEL_PRIVATE"

        cloud.invite_to_channel(layout.files_channel_id, [ANA], actor=CARLOS)
        as_ana = cloud.chat(layout.files_channel_id)
        assert not as_ana.creator and as_ana.role == ChatRole.SUBSCRIBER
        assert not as_ana.muted and not as_ana.archived
        assert await ana.runtime.transport.find_vaults() == ()
        assert cloud.folders() == {}

    run(scenario())


def test_list_chats_hides_shared_space_channels_owned_or_joined(tmp_path: Path) -> None:
    async def scenario() -> None:
        ana = account_device(tmp_path, "ana-desk")
        carlos = account_device(tmp_path, "carlos-desk")
        await sign_in(ana)
        await sign_in_as(carlos, CARLOS)
        cloud = FakeTelegramCloud(tmp_path)
        owned = cloud.create_channel("Bento · Espacio", "bento:v1:space-files:spc_x\nCreado por Bento.", actor=ANA)
        joined = cloud.create_channel("Bento · Espacio sync", "bento:v1:space-sync:spc_x", actor=CARLOS)
        cloud.invite_to_channel(joined.id, [ANA], actor=CARLOS)
        news = cloud.create_channel("Noticias", "Canal de Carlos", actor=CARLOS)
        cloud.invite_to_channel(news.id, [ANA], actor=CARLOS)

        ana_chats = await ana.runtime.chats.list_chats()
        carlos_chats = await carlos.runtime.chats.list_chats()

        assert {chat.id for chat in cloud.dialogs()} >= {owned.id, joined.id, news.id}
        assert {chat.title for chat in ana_chats} == {"Saved Messages", "Carlos Ruiz", "Familia", "Noticias"}
        assert TelegramChat(id=news.id, title="Noticias", kind=TelegramChatKind.CHANNEL) in carlos_chats
        assert joined.id not in {chat.id for chat in carlos_chats}
        assert owned.id not in {chat.id for chat in carlos_chats}

    run(scenario())


# 5. Two people in one channel through the adapters ----------------------------------------------------------------


def test_an_admin_with_post_uploads_parts_to_another_accounts_channel(tmp_path: Path) -> None:
    async def scenario() -> None:
        ana = account_device(tmp_path, "ana-desk")
        carlos = account_device(tmp_path, "carlos-desk")
        await sign_in(ana)
        await sign_in_as(carlos, CARLOS)
        cloud = FakeTelegramCloud(tmp_path)
        channel = cloud.create_channel("Bento · Archivos compartidos", "Álbum familiar")
        layout = VaultLayout(
            vault_id="vlt_shared",
            files_channel_id=channel.id,
            sync_channel_id=channel.id,
            inbox_channel_id=channel.id,
        )
        source = _write(tmp_path / "part.bin", b"bytes de Carlos")

        with pytest.raises(StorageUnavailableError) as outsider:
            await carlos.runtime.parts.upload_part(layout, source, filename="p.bin")
        assert reason_of(outsider) == "CHANNEL_PRIVATE"
        cloud.invite_to_channel(channel.id, [CARLOS])
        with pytest.raises(StorageUnavailableError) as subscriber:
            await carlos.runtime.parts.upload_part(layout, source, filename="p.bin")
        assert reason_of(subscriber) == "CHAT_WRITE_FORBIDDEN"
        promoted = cloud.edit_admin(channel.id, CARLOS, FakeAdminRights(post=True))
        assert promoted.role == ChatRole.ADMIN and promoted.promoted_by == ANA

        part = await carlos.runtime.parts.upload_part(layout, source, filename="p.bin")

        message = cloud.message(channel.id, part.message_id)
        assert message is not None and message.from_id == CARLOS
        assert part.channel_id == channel.id and part.size_bytes == len(b"bytes de Carlos")
        downloaded = await ana.runtime.parts.download_part(part, tmp_path / "out" / "p.bin")
        assert downloaded.read_bytes() == b"bytes de Carlos"
        assert await ana.runtime.parts.read_part_range(part, 9, 6) == b"Carlos"

    run(scenario())


# 6. Legacy single-account clouds ----------------------------------------------------------------------------------

LEGACY_CHANNEL = -1001000000001
LEGACY_FOLLOWED = -1001000000002
OLD_DATE = "2026-08-01T10:00:00+00:00"


def _legacy_authorization(authorization_id: str, hash_value: int, device: tuple[str, str, str]) -> dict[str, Any]:
    return {
        "id": authorization_id,
        "hash": hash_value,
        "device_model": device[0],
        "platform": device[1],
        "app_name": device[2],
        "created_at": "2025-07-28T10:00:00+00:00",
        "last_active_at": OLD_DATE,
    }


def _legacy_chat(
    chat_id: int,
    kind: str,
    title: str,
    *,
    creator: bool,
    muted: bool,
    archived: bool,
    messages: list[dict[str, Any]],
    about: str = "",
) -> dict[str, Any]:
    return {
        "id": chat_id,
        "kind": kind,
        "title": title,
        "about": about,
        "creator": creator,
        "pinned_message_id": None,
        "muted": muted,
        "archived": archived,
        "next_message_id": len(messages) + 1,
        "messages": messages,
    }


def write_legacy_cloud(root: Path) -> None:
    """A directory exactly as the single-account simulator wrote it (`cloud.json` version 1, chats without members)."""
    cloud = {
        "version": 1,
        "user_id": ANA,
        "authorizations": [
            _legacy_authorization("auth_phone", 5550000000000001, ("Pixel 8", "Android 15", "Telegram Android 11.4")),
            _legacy_authorization("auth_x", 4242424242, ("old-desk", "linux", "Bento")),
        ],
        "login_tokens": {},
        "folders": {"Bento": [LEGACY_CHANNEL]},
        "next_channel_seq": 3,
    }
    part = {"kind": "document", "filename": "parte.bin", "mime_type": "application/octet-stream", "size_bytes": 5}
    chats = {
        LEGACY_CHANNEL: _legacy_chat(
            LEGACY_CHANNEL,
            "channel",
            "Bento · Archivos",
            creator=True,
            muted=True,
            archived=True,
            about=channel_about(VaultChannelRole.FILES, "vlt_legacy"),
            messages=[
                {"id": 1, "date": OLD_DATE, "text": "hola", "media": None, "reactions": ["👍"]},
                {"id": 2, "date": OLD_DATE, "text": None, "media": part, "reactions": []},
            ],
        ),
        LEGACY_FOLLOWED: _legacy_chat(
            LEGACY_FOLLOWED,
            "channel",
            "Noticias",
            creator=False,
            muted=False,
            archived=False,
            messages=[{"id": 1, "date": OLD_DATE, "text": "bienvenidos", "media": None, "reactions": []}],
        ),
        ANA: _legacy_chat(
            ANA,
            "saved",
            "Saved Messages",
            creator=True,
            muted=False,
            archived=False,
            messages=[{"id": 1, "date": OLD_DATE, "text": "nota vieja", "media": None, "reactions": []}],
        ),
    }
    root.mkdir(parents=True, exist_ok=True)
    (root / "cloud.json").write_text(json.dumps(cloud), encoding="utf-8")
    for chat_id, payload in chats.items():
        directory = root / "chats" / str(chat_id)
        directory.mkdir(parents=True)
        (directory / "chat.json").write_text(json.dumps(payload), encoding="utf-8")
    (root / "chats" / str(LEGACY_CHANNEL) / "docs").mkdir()
    (root / "chats" / str(LEGACY_CHANNEL) / "docs" / "2.bin").write_bytes(b"parte")


def test_legacy_cloud_is_upgraded_and_persisted(tmp_path: Path) -> None:
    write_legacy_cloud(tmp_path)
    cloud = FakeTelegramCloud(tmp_path)

    cloud.ensure_ready()

    persisted = json.loads((tmp_path / "cloud.json").read_text(encoding="utf-8"))
    assert persisted["version"] == 2
    assert set(persisted["accounts"]) == {str(person.user_id) for person in SEEDED_PEOPLE}
    assert "user_id" not in persisted and "folders" not in persisted
    assert cloud.people() == SEEDED_PEOPLE
    assert cloud.folders() == {"Bento": (LEGACY_CHANNEL,)}
    assert cloud.folders(actor=CARLOS) == {}
    old_session = cloud.authorization("auth_x")
    assert old_session is not None and old_session.user_id == ANA and old_session.device_model == "old-desk"
    assert {item.id for item in cloud.authorizations()} == {"auth_phone", "auth_x"}
    assert [item.device_model for item in cloud.authorizations(user_id=CARLOS)] == ["iPhone 15"]
    for person in SEEDED_PEOPLE:
        saved = [chat for chat in cloud.dialogs(actor=person.user_id) if chat.kind == TelegramChatKind.SAVED]
        assert [chat.id for chat in saved] == [person.user_id]
    _, carlos_saved = cloud.read_chat(CARLOS, actor=CARLOS)
    assert [message.text for message in carlos_saved] == ["Notas de Carlos Ruiz"]
    _, ana_saved = cloud.read_chat(ANA)
    assert [(message.text, message.from_id) for message in ana_saved] == [("nota vieja", ANA)]


def test_legacy_chats_are_read_as_the_default_accounts(tmp_path: Path) -> None:
    write_legacy_cloud(tmp_path)
    cloud = FakeTelegramCloud(tmp_path)

    chat, messages = cloud.read_chat(LEGACY_CHANNEL)

    assert (chat.creator, chat.role, chat.muted, chat.archived) == (True, ChatRole.CREATOR, True, True)
    assert chat.broadcast and chat.participants_count == 1 and chat.last_message_id == 2
    assert chat.admin_rights == FakeAdminRights.full()
    assert messages[0].from_id == ANA and messages[0].text == "hola"
    assert messages[0].reactions == ("👍",) and messages[0].user_reactions == ((ANA, "👍"),)
    assert messages[1].media is not None and messages[1].media.filename == "parte.bin"
    assert cloud.document_path(LEGACY_CHANNEL, 2).read_bytes() == b"parte"

    followed = cloud.chat(LEGACY_FOLLOWED)
    assert not followed.creator and followed.role == ChatRole.SUBSCRIBER and followed.admin_rights is None
    with pytest.raises(StorageUnavailableError) as read_only:
        cloud.post_message(LEGACY_FOLLOWED, text="hola")
    assert reason_of(read_only) == "CHAT_WRITE_FORBIDDEN"

    with pytest.raises(StorageUnavailableError) as foreign:
        cloud.chat(LEGACY_CHANNEL, actor=CARLOS)
    assert reason_of(foreign) == "CHANNEL_PRIVATE"
    assert {item.id for item in cloud.dialogs(actor=CARLOS)}.isdisjoint({LEGACY_CHANNEL, LEGACY_FOLLOWED})

    posted = cloud.post_message(LEGACY_CHANNEL, text="nuevo")
    assert posted.id == 3 and posted.from_id == ANA
    assert cloud.create_channel("Otro").id == -1001000000003


def test_a_device_with_a_legacy_session_stays_signed_in_as_the_default_account(tmp_path: Path) -> None:
    async def scenario() -> None:
        write_legacy_cloud(tmp_path)
        key_store = MemoryKeyStore()
        key_store.values[TELEGRAM_SESSION] = b"bento-fake-session:v1:auth_x"
        options = FakeTelegramOptions(device_model="old-desk", platform="linux", app_name="Bento")
        device = Device(runtime=create_fake_telegram_runtime(tmp_path, key_store, options=options), key_store=key_store)

        status = await device.runtime.account.status()

        assert status.authorized and status.account == FAKE_USER
        sessions = await device.runtime.account.list_authorizations()
        assert sessions[0].current and sessions[0].device_model == "old-desk"
        assert {item.title for item in await device.runtime.chats.list_chats()} == {"Saved Messages", "Noticias"}

    run(scenario())


# 7. Remote proxy --------------------------------------------------------------------------------------------------


@pytest.fixture
def remote(tmp_path: Path) -> Iterator[RemoteFakeTelegramCloud]:
    http = make_http_server(tmp_path / "served-cloud")
    thread = threading.Thread(target=http.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    thread.start()
    try:
        url = f"http://127.0.0.1:{http.server_address[1]}"
        yield RemoteFakeTelegramCloud(url, tmp_path / "client-cache", timeout=30)
    finally:
        http.shutdown()
        http.server_close()


def test_remote_cloud_resolves_accounts(remote: RemoteFakeTelegramCloud) -> None:
    assert remote.resolve_account("carlos") == CARLOS
    assert remote.resolve_account("") == ANA
    assert remote.account(CARLOS) == TelegramAccount(
        user_id=CARLOS, display_name="Carlos Ruiz", username="carlosruiz", phone_masked="+57 ••• ••• 02"
    )
    assert remote.people() == SEEDED_PEOPLE
    assert remote.profile_photo(DANI) is None
    with pytest.raises(ValidationFailedError):
        remote.resolve_account("nadie")


def test_remote_cloud_runs_the_invite_and_admin_flow_across_accounts(remote: RemoteFakeTelegramCloud) -> None:
    channel = remote.create_channel("Familia Bento", "Álbum", actor=CARLOS)
    assert channel.creator and channel.role is ChatRole.CREATOR and type(channel.role) is ChatRole
    expires = datetime.now(UTC) + timedelta(days=1)

    invite = remote.export_chat_invite(channel.id, request_needed=True, expire_date=expires, actor=CARLOS)

    assert isinstance(invite, FakeInvite)
    assert invite.request_needed and invite.expire_date == expires and invite.admin_id == CARLOS
    check = remote.check_chat_invite(invite.hash, actor=ANA)
    assert check == FakeInviteCheck(
        already_member=False,
        title="Familia Bento",
        about="Álbum",
        broadcast=True,
        request_needed=True,
        participants_count=1,
    )
    with pytest.raises(StorageUnavailableError) as sent:
        remote.import_chat_invite(invite.hash, actor=ANA)
    assert reason_of(sent) == "INVITE_REQUEST_SENT"

    requests = remote.join_requests(channel.id, actor=CARLOS)
    assert len(requests) == 1 and isinstance(requests[0], FakeInviteImporter)
    assert (requests[0].user_id, requests[0].requested, requests[0].invite_hash) == (ANA, True, invite.hash)
    assert requests[0].contact and isinstance(requests[0].date, datetime)
    assert remote.hide_join_request(channel.id, ANA, approved=True, actor=CARLOS) is None
    assert remote.join_requests(channel.id, actor=CARLOS) == ()
    joined = remote.check_chat_invite(invite.hash, actor=ANA)
    assert joined.already_member and joined.chat_id == channel.id

    promoted = remote.edit_admin(channel.id, ANA, FakeAdminRights(post=True), actor=CARLOS)

    assert isinstance(promoted, FakeParticipant)
    assert promoted.role is ChatRole.ADMIN and type(promoted.role) is ChatRole
    assert promoted.admin_rights == FakeAdminRights(post=True) and promoted.promoted_by == CARLOS
    rows = remote.participants(channel.id, actor=CARLOS)
    assert {(row.user_id, row.role) for row in rows} == {(CARLOS, ChatRole.CREATOR), (ANA, ChatRole.ADMIN)}
    seen = {chat.id: chat for chat in remote.dialogs(actor=ANA)}
    assert seen[channel.id].role is ChatRole.ADMIN and seen[channel.id].admin_rights == FakeAdminRights(post=True)
    assert channel.id not in {chat.id for chat in remote.dialogs(actor=DANI)}


def test_remote_documents_are_downloaded_as_the_acting_account(remote: RemoteFakeTelegramCloud) -> None:
    channel = remote.create_channel("Bento · Compartido", actor=CARLOS)
    remote.invite_to_channel(channel.id, [ANA], actor=CARLOS)
    remote.edit_admin(channel.id, ANA, FakeAdminRights(post=True), actor=CARLOS)
    message = remote.post_message(channel.id, document=DocumentUpload(b"foto de ana", "foto.jpg"), actor=ANA)
    assert message.from_id == ANA

    as_carlos = remote.document_path(channel.id, message.id, actor=CARLOS)
    as_ana = remote.document_path(channel.id, message.id, actor=ANA)

    assert as_carlos.read_bytes() == b"foto de ana" and as_ana.read_bytes() == b"foto de ana"
    assert as_carlos != as_ana
    with pytest.raises(StorageUnavailableError) as outsider:
        remote.document_path(channel.id, message.id, actor=DANI)
    assert reason_of(outsider) == "CHANNEL_PRIVATE"
    _, carlos_saved = remote.read_chat(CARLOS, actor=CARLOS)
    assert [item.text for item in carlos_saved] == ["Notas de Carlos Ruiz"]


def test_codec_round_trips_the_people_and_membership_values() -> None:
    date = datetime(2026, 9, 1, 10, 0, tzinfo=UTC)
    values: tuple[object, ...] = (
        FakeAdminRights(post=True, invite=True),
        FakeAdminRights.full(),
        FakeInvite(
            hash="abc",
            chat_id=-1001000000005,
            admin_id=CARLOS,
            date=date,
            request_needed=True,
            expire_date=date + timedelta(days=1),
            usage_limit=3,
            usage=1,
            requested=2,
        ),
        FakeInviteCheck(already_member=False, title="Familia", broadcast=True, request_needed=True),
        FakeInviteCheck(already_member=True, title="Familia", chat_id=-1001000000005),
        FakeInviteImporter(user_id=ANA, date=date, requested=True, invite_hash="abc", contact=True),
        FakeParticipant(user_id=ANA, role=ChatRole.ADMIN, date=date, admin_rights=FakeAdminRights(post=True)),
        SEEDED_PEOPLE[1],
        FakePerson(user_id=777000101, short="zoe", name="Zoe", username="zoe", phone="+573017000101", photo=False),
        ChatRole.ADMIN,
        ChatRole.SUBSCRIBER,
    )
    for value in values:
        decoded = decode(json.loads(json.dumps(encode(value))))
        assert decoded == value and type(decoded) is type(value)
    participant = decode(json.loads(json.dumps(encode(values[6]))))
    assert type(participant.role) is ChatRole and type(participant.admin_rights) is FakeAdminRights
    assert type(decode(encode(SEEDED_PEOPLE[1])).contacts) is tuple


def _write(path: Path, payload: bytes) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(payload)
    return path
