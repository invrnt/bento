from __future__ import annotations

from collections.abc import Callable, Iterator
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
from tests.integration.fake_telegram.support import ManualClock

from bento.adapters.fake_telegram import ChatRole, DocumentUpload, FakeAdminRights, FakeTelegramCloud
from bento.adapters.fake_telegram.model import (
    CHANNEL_PRIVATE,
    CHAT_ADMIN_REQUIRED,
    CHAT_WRITE_FORBIDDEN,
    HIDE_REQUESTER_MISSING,
    INVITE_HASH_EXPIRED,
    INVITE_HASH_INVALID,
    INVITE_REQUEST_SENT,
    MESSAGE_AUTHOR_REQUIRED,
    MESSAGE_DELETE_FORBIDDEN,
    RIGHT_FORBIDDEN,
    USER_ADMIN_INVALID,
    USER_ALREADY_PARTICIPANT,
    USER_CREATOR,
    USER_NOT_PARTICIPANT,
)
from bento.domain.errors import StorageUnavailableError

ANA = 777000001
CARLOS = 777000002
BETO = 777000003
DANI = 777000004
POST = FakeAdminRights(post=True)
START = 1_790_000_000.0


@contextmanager
def raises_reason(code: str) -> Iterator[None]:
    with pytest.raises(StorageUnavailableError) as exc_info:
        yield
    assert exc_info.value.details.get("reason") == code


@pytest.fixture
def clock() -> ManualClock:
    return ManualClock(current=START)


@pytest.fixture
def cloud(tmp_path: Path, clock: ManualClock) -> FakeTelegramCloud:
    return FakeTelegramCloud(tmp_path, clock=clock)


def make_channel(cloud: FakeTelegramCloud, *members: int) -> int:
    """A broadcast channel Ana creates, with `members` invited as subscribers."""
    chat = cloud.create_channel("Bóveda familiar", "Fotos de la familia")
    if members:
        cloud.invite_to_channel(chat.id, members)
    return chat.id


def dialog_ids(cloud: FakeTelegramCloud, actor: int) -> set[int]:
    return {chat.id for chat in cloud.dialogs(actor=actor)}


def note(name: str = "nota.txt") -> DocumentUpload:
    return DocumentUpload(b"contenido cifrado", name)


# Permission matrix -------------------------------------------------------------------------------------------

ROLE_RIGHTS: dict[str, FakeAdminRights | None] = {
    "subscriber": None,
    "post": POST,
    "edit": FakeAdminRights(edit=True),
    "delete": FakeAdminRights(delete=True),
    "post+edit": FakeAdminRights(post=True, edit=True),
    "creator": None,
}
OPERATIONS = ("post", "post_document", "post_pinned", "pin", "edit_others", "delete_others", "react")
_ALLOWED: dict[str, str | None] = dict.fromkeys(OPERATIONS)
EXPECTED: dict[str, dict[str, str | None]] = {
    "subscriber": {
        "post": CHAT_WRITE_FORBIDDEN,
        "post_document": CHAT_WRITE_FORBIDDEN,
        "post_pinned": CHAT_WRITE_FORBIDDEN,
        "pin": CHAT_ADMIN_REQUIRED,
        "edit_others": MESSAGE_AUTHOR_REQUIRED,
        "delete_others": MESSAGE_DELETE_FORBIDDEN,
        "react": None,
    },
    "post": {
        **_ALLOWED,
        "post_pinned": CHAT_ADMIN_REQUIRED,
        "pin": CHAT_ADMIN_REQUIRED,
        "edit_others": MESSAGE_AUTHOR_REQUIRED,
        "delete_others": MESSAGE_DELETE_FORBIDDEN,
    },
    "edit": {
        **_ALLOWED,
        "post": CHAT_WRITE_FORBIDDEN,
        "post_document": CHAT_WRITE_FORBIDDEN,
        "post_pinned": CHAT_WRITE_FORBIDDEN,
        "delete_others": MESSAGE_DELETE_FORBIDDEN,
    },
    "delete": {
        **_ALLOWED,
        "post": CHAT_WRITE_FORBIDDEN,
        "post_document": CHAT_WRITE_FORBIDDEN,
        "post_pinned": CHAT_WRITE_FORBIDDEN,
        "pin": CHAT_ADMIN_REQUIRED,
        "edit_others": MESSAGE_AUTHOR_REQUIRED,
    },
    "post+edit": {**_ALLOWED, "delete_others": MESSAGE_DELETE_FORBIDDEN},
    "creator": dict(_ALLOWED),
}
MATRIX = [
    pytest.param(role, operation, EXPECTED[role][operation], id=f"{role}-{operation}")
    for role in EXPECTED
    for operation in OPERATIONS
]


def _operation(cloud: FakeTelegramCloud, chat_id: int, operation: str, actor: int, target: int) -> Callable[[], object]:
    actions: dict[str, Callable[[], object]] = {
        "post": lambda: cloud.post_message(chat_id, text="Nuevo", actor=actor),
        "post_document": lambda: cloud.post_message(chat_id, document=note(), actor=actor),
        "post_pinned": lambda: cloud.post_message(chat_id, text="Fijado", pin=True, actor=actor),
        "pin": lambda: cloud.pin_message(chat_id, target, actor=actor),
        "edit_others": lambda: cloud.edit_message(chat_id, target, text="Editado", actor=actor),
        "delete_others": lambda: cloud.delete_messages(chat_id, [target], actor=actor),
        "react": lambda: cloud.set_reaction(chat_id, target, "👍", actor=actor),
    }
    return actions[operation]


@pytest.mark.parametrize(("role", "operation", "expected"), MATRIX)
def test_channel_permission_matrix(cloud: FakeTelegramCloud, role: str, operation: str, expected: str | None) -> None:
    chat_id = make_channel(cloud, CARLOS, BETO)
    cloud.edit_admin(chat_id, BETO, POST)
    ana_message = cloud.post_message(chat_id, text="De Ana").id
    beto_message = cloud.post_message(chat_id, text="De Beto", actor=BETO).id
    if ROLE_RIGHTS[role] is not None:
        cloud.edit_admin(chat_id, CARLOS, ROLE_RIGHTS[role])
    actor, target = (ANA, beto_message) if role == "creator" else (CARLOS, ana_message)
    action = _operation(cloud, chat_id, operation, actor, target)
    before = cloud.read_chat(chat_id)

    if expected is not None:
        with raises_reason(expected):
            action()
        assert cloud.read_chat(chat_id) == before
        return

    action()
    chat, messages = cloud.read_chat(chat_id)
    if operation.startswith("post"):
        posted = messages[-1]
        assert posted.id == before[0].last_message_id + 1
        assert posted.from_id == actor
        assert (posted.media is not None) == (operation == "post_document")
        assert chat.pinned_message_id == (posted.id if operation == "post_pinned" else None)
    elif operation == "pin":
        assert chat.pinned_message_id == target
    elif operation == "edit_others":
        edited = cloud.message(chat_id, target)
        assert edited is not None
        assert edited.text == "Editado" and edited.edit_date is not None
        assert edited.from_id != actor
    elif operation == "delete_others":
        assert cloud.message(chat_id, target) is None
    else:
        reacted = cloud.message(chat_id, target)
        assert reacted is not None and (actor, "👍") in reacted.user_reactions


def test_admin_with_post_manages_only_its_own_messages(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)
    cloud.edit_admin(chat_id, CARLOS, POST)
    ana_message = cloud.post_message(chat_id, text="De Ana")

    document = cloud.post_message(chat_id, document=note("factura.pdf"), actor=CARLOS)
    text = cloud.post_message(chat_id, text="Hola", actor=CARLOS)
    edited = cloud.edit_message(chat_id, text.id, text="Hola de nuevo", actor=CARLOS)

    assert ana_message.from_id == ANA
    assert document.from_id == CARLOS and document.media is not None
    assert document.media.filename == "factura.pdf"
    assert cloud.document_path(chat_id, document.id, actor=CARLOS).read_bytes() == b"contenido cifrado"
    assert edited.text == "Hola de nuevo" and edited.from_id == CARLOS
    with raises_reason(MESSAGE_AUTHOR_REQUIRED):
        cloud.edit_message(chat_id, ana_message.id, text="Hackeado", actor=CARLOS)
    with raises_reason(MESSAGE_DELETE_FORBIDDEN):
        cloud.delete_messages(chat_id, [ana_message.id], actor=CARLOS)
    with raises_reason(MESSAGE_DELETE_FORBIDDEN):
        cloud.delete_messages(chat_id, [document.id, ana_message.id], actor=CARLOS)
    assert [item.id for item in cloud.read_chat(chat_id)[1]] == [ana_message.id, document.id, text.id]
    assert cloud.message(chat_id, ana_message.id) == ana_message

    assert cloud.delete_messages(chat_id, [document.id, text.id], actor=CARLOS) == 2
    assert [item.id for item in cloud.read_chat(chat_id)[1]] == [ana_message.id]


def test_reactions_are_one_per_account(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)
    message_id = cloud.post_message(chat_id, text="Foto").id

    cloud.set_reaction(chat_id, message_id, "👍")
    cloud.set_reaction(chat_id, message_id, "❤️", actor=CARLOS)
    both = cloud.message(chat_id, message_id)
    cloud.set_reaction(chat_id, message_id, "🔥", actor=CARLOS)
    replaced = cloud.message(chat_id, message_id)
    cloud.set_reaction(chat_id, message_id, "", actor=CARLOS)
    removed = cloud.message(chat_id, message_id)

    assert both is not None and replaced is not None and removed is not None
    assert dict(both.user_reactions) == {ANA: "👍", CARLOS: "❤️"}
    assert sorted(both.reactions) == sorted(["👍", "❤️"])
    assert dict(replaced.user_reactions) == {ANA: "👍", CARLOS: "🔥"}
    assert len(replaced.reactions) == 2
    assert removed.user_reactions == ((ANA, "👍"),)
    assert removed.reactions == ("👍",)


# Admin management --------------------------------------------------------------------------------------------


@pytest.mark.parametrize("carlos_rights", [None, POST], ids=["subscriber", "admin-without-add-admins"])
def test_only_creator_or_add_admins_may_edit_admins(
    cloud: FakeTelegramCloud, carlos_rights: FakeAdminRights | None
) -> None:
    chat_id = make_channel(cloud, CARLOS, BETO)
    if carlos_rights is not None:
        cloud.edit_admin(chat_id, CARLOS, carlos_rights)

    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.edit_admin(chat_id, BETO, POST, actor=CARLOS)
    assert cloud.chat(chat_id, actor=BETO).role == ChatRole.SUBSCRIBER


def test_edit_admin_rejects_non_members_and_the_creator(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)
    cloud.edit_admin(chat_id, CARLOS, FakeAdminRights(add_admins=True, post=True))

    with raises_reason(USER_NOT_PARTICIPANT):
        cloud.edit_admin(chat_id, DANI, POST)
    with raises_reason(USER_CREATOR):
        cloud.edit_admin(chat_id, ANA, POST, actor=CARLOS)
    with raises_reason(USER_CREATOR):
        cloud.edit_admin(chat_id, ANA, None)


def test_admin_grants_only_rights_it_has(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS, BETO)
    cloud.edit_admin(chat_id, CARLOS, FakeAdminRights(add_admins=True, post=True))

    promoted = cloud.edit_admin(chat_id, BETO, POST, actor=CARLOS)
    with raises_reason(RIGHT_FORBIDDEN):
        cloud.edit_admin(chat_id, BETO, FakeAdminRights(post=True, edit=True), actor=CARLOS)

    assert (promoted.user_id, promoted.role, promoted.promoted_by) == (BETO, ChatRole.ADMIN, CARLOS)
    assert promoted.admin_rights == POST
    assert cloud.chat(chat_id, actor=BETO).admin_rights == POST
    cloud.post_message(chat_id, text="Hola", actor=BETO)


def test_admin_cannot_edit_admins_promoted_by_someone_else(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS, BETO)
    cloud.edit_admin(chat_id, CARLOS, FakeAdminRights(add_admins=True, post=True))
    cloud.edit_admin(chat_id, BETO, POST)

    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.edit_admin(chat_id, BETO, None, actor=CARLOS)
    assert cloud.chat(chat_id, actor=BETO).role == ChatRole.ADMIN

    demoted = cloud.edit_admin(chat_id, BETO, None)
    assert demoted.role == ChatRole.SUBSCRIBER


@pytest.mark.parametrize("rights", [None, FakeAdminRights()], ids=["none", "no-rights"])
def test_demoting_an_admin_makes_it_a_subscriber(cloud: FakeTelegramCloud, rights: FakeAdminRights | None) -> None:
    chat_id = make_channel(cloud, CARLOS)
    cloud.edit_admin(chat_id, CARLOS, POST)
    own = cloud.post_message(chat_id, text="Mío", actor=CARLOS)

    demoted = cloud.edit_admin(chat_id, CARLOS, rights)

    assert (demoted.role, demoted.admin_rights, demoted.promoted_by) == (ChatRole.SUBSCRIBER, None, None)
    view = cloud.chat(chat_id, actor=CARLOS)
    assert (view.role, view.admin_rights, view.creator) == (ChatRole.SUBSCRIBER, None, False)
    with raises_reason(CHAT_WRITE_FORBIDDEN):
        cloud.post_message(chat_id, text="Otro", actor=CARLOS)
    with raises_reason(MESSAGE_AUTHOR_REQUIRED):
        cloud.edit_message(chat_id, own.id, text="Cambio", actor=CARLOS)


def test_chat_view_reports_role_and_rights_per_viewer(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS, BETO)
    cloud.edit_admin(chat_id, CARLOS, POST)

    ana = cloud.chat(chat_id)
    carlos = cloud.chat(chat_id, actor=CARLOS)
    beto = cloud.chat(chat_id, actor=BETO)

    assert (ana.role, ana.creator, ana.admin_rights) == (ChatRole.CREATOR, True, FakeAdminRights.full())
    assert (carlos.role, carlos.creator, carlos.admin_rights) == (ChatRole.ADMIN, False, POST)
    assert (beto.role, beto.creator, beto.admin_rights) == (ChatRole.SUBSCRIBER, False, None)
    assert ana.broadcast and carlos.broadcast and beto.broadcast
    assert ana.participants_count == carlos.participants_count == beto.participants_count == 3
    with raises_reason(CHANNEL_PRIVATE):
        cloud.chat(chat_id, actor=DANI)


# Participants ------------------------------------------------------------------------------------------------


def test_participants_list_roles_promoters_and_contacts_relative_to_viewer(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS, DANI)
    cloud.edit_admin(chat_id, CARLOS, FakeAdminRights(add_admins=True, invite=True, post=True))
    cloud.invite_to_channel(chat_id, [BETO], actor=CARLOS)
    cloud.edit_admin(chat_id, BETO, POST, actor=CARLOS)

    rows = {row.user_id: row for row in cloud.participants(chat_id)}
    from_carlos = {row.user_id: row.contact for row in cloud.participants(chat_id, actor=CARLOS)}

    assert {user_id: row.role for user_id, row in rows.items()} == {
        ANA: ChatRole.CREATOR,
        CARLOS: ChatRole.ADMIN,
        BETO: ChatRole.ADMIN,
        DANI: ChatRole.SUBSCRIBER,
    }
    assert {user_id: row.promoted_by for user_id, row in rows.items()} == {
        ANA: None,
        CARLOS: ANA,
        BETO: CARLOS,
        DANI: None,
    }
    assert (rows[CARLOS].inviter_id, rows[BETO].inviter_id, rows[DANI].inviter_id) == (ANA, CARLOS, ANA)
    assert rows[ANA].admin_rights == FakeAdminRights.full()
    assert rows[BETO].admin_rights == POST
    assert rows[DANI].admin_rights is None
    assert {user_id: row.contact for user_id, row in rows.items()} == {
        ANA: False,
        CARLOS: True,
        BETO: True,
        DANI: False,
    }
    assert from_carlos == {ANA: True, CARLOS: False, BETO: True, DANI: False}
    assert {row.user_id for row in cloud.participants(chat_id, actor=BETO)} == set(rows)


def test_subscribers_cannot_list_broadcast_participants(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)

    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.participants(chat_id, actor=CARLOS)
    with raises_reason(CHANNEL_PRIVATE):
        cloud.participants(chat_id, actor=DANI)


# Invite links ------------------------------------------------------------------------------------------------


def test_export_chat_invite_returns_a_link_with_its_options(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    expires = cloud.now() + timedelta(days=1)

    invite = cloud.export_chat_invite(chat_id, request_needed=True, expire_date=expires, usage_limit=5, title="Fam")

    assert invite.link == f"https://t.me/+{invite.hash}"
    assert (invite.chat_id, invite.admin_id, invite.title) == (chat_id, ANA, "Fam")
    assert (invite.request_needed, invite.expire_date, invite.usage_limit) == (True, expires, 5)
    assert (invite.usage, invite.requested, invite.revoked) == (0, 0, False)
    assert invite.date == datetime.fromtimestamp(START, UTC)
    assert cloud.export_chat_invite(chat_id).hash != invite.hash


def test_subscriber_cannot_export_invites(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)

    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.export_chat_invite(chat_id, actor=CARLOS)
    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.chat_invites(chat_id, actor=CARLOS)


def test_check_chat_invite_before_and_after_joining(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)

    stranger = cloud.check_chat_invite(invite.hash, actor=CARLOS)
    member = cloud.check_chat_invite(invite.hash)

    assert stranger.already_member is False and stranger.chat_id is None
    assert (stranger.title, stranger.about, stranger.broadcast) == ("Bóveda familiar", "Fotos de la familia", True)
    assert (stranger.request_needed, stranger.participants_count) == (True, 1)
    assert member.already_member is True and member.chat_id == chat_id
    assert member.title == "Bóveda familiar"


def test_unknown_invite_hash_is_invalid(cloud: FakeTelegramCloud) -> None:
    make_channel(cloud)

    with raises_reason(INVITE_HASH_INVALID):
        cloud.check_chat_invite("no-such-hash", actor=CARLOS)
    with raises_reason(INVITE_HASH_INVALID):
        cloud.import_chat_invite("no-such-hash", actor=CARLOS)


@pytest.mark.parametrize("cause", ["revoked", "expired", "usage_limit"])
def test_unusable_links_are_expired(cloud: FakeTelegramCloud, clock: ManualClock, cause: str) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(
        chat_id,
        expire_date=cloud.now() + timedelta(hours=1) if cause == "expired" else None,
        usage_limit=1 if cause == "usage_limit" else None,
    )
    assert cloud.check_chat_invite(invite.hash, actor=CARLOS).already_member is False

    if cause == "revoked":
        assert cloud.revoke_chat_invite(chat_id, invite.hash).revoked is True
    elif cause == "expired":
        clock.advance(3601)
    else:
        cloud.import_chat_invite(invite.hash, actor=BETO)

    with raises_reason(INVITE_HASH_EXPIRED):
        cloud.check_chat_invite(invite.hash, actor=CARLOS)
    with raises_reason(INVITE_HASH_EXPIRED):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)
    assert CARLOS not in {row.user_id for row in cloud.participants(chat_id)}


def test_chat_invites_list_active_or_revoked_links(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    kept = cloud.export_chat_invite(chat_id, title="Activo")
    gone = cloud.export_chat_invite(chat_id, title="Viejo")
    cloud.revoke_chat_invite(chat_id, gone.hash)

    assert [invite.hash for invite in cloud.chat_invites(chat_id)] == [kept.hash]
    assert [invite.hash for invite in cloud.chat_invites(chat_id, revoked=True)] == [gone.hash]


def test_import_without_approval_joins_directly(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id)
    assert chat_id not in dialog_ids(cloud, CARLOS)

    joined = cloud.import_chat_invite(invite.hash, actor=CARLOS)

    assert (joined.id, joined.role, joined.participants_count) == (chat_id, ChatRole.SUBSCRIBER, 2)
    assert chat_id in dialog_ids(cloud, CARLOS)
    assert cloud.chat_invites(chat_id)[0].usage == 1
    importers = cloud.invite_importers(chat_id, requested=False)
    assert [(row.user_id, row.requested, row.invite_hash, row.approved_by) for row in importers] == [
        (CARLOS, False, invite.hash, None)
    ]
    assert importers[0].contact is True
    assert cloud.join_requests(chat_id) == ()
    with raises_reason(CHAT_WRITE_FORBIDDEN):
        cloud.post_message(chat_id, text="Hola", actor=CARLOS)


def test_importing_a_link_as_a_member_is_rejected(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id)
    cloud.import_chat_invite(invite.hash, actor=CARLOS)

    with raises_reason(USER_ALREADY_PARTICIPANT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)
    with raises_reason(USER_ALREADY_PARTICIPANT):
        cloud.import_chat_invite(invite.hash)
    assert cloud.chat_invites(chat_id)[0].usage == 1


# Join requests -----------------------------------------------------------------------------------------------


def test_request_link_files_one_request_without_joining(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)

    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)

    with raises_reason(CHANNEL_PRIVATE):
        cloud.read_chat(chat_id, actor=CARLOS)
    assert chat_id not in dialog_ids(cloud, CARLOS)
    assert [row.user_id for row in cloud.join_requests(chat_id)] == [CARLOS]
    assert cloud.chat(chat_id).participants_count == 1
    assert cloud.check_chat_invite(invite.hash, actor=CARLOS).already_member is False


def test_join_requests_list_newest_first_with_details(cloud: FakeTelegramCloud, clock: ManualClock) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)
    clock.advance(60)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=DANI)

    requests = cloud.join_requests(chat_id)

    assert [(row.user_id, row.requested, row.invite_hash, row.contact) for row in requests] == [
        (DANI, True, invite.hash, False),
        (CARLOS, True, invite.hash, True),
    ]
    assert [row.date for row in requests] == [
        datetime.fromtimestamp(START + 60, UTC),
        datetime.fromtimestamp(START, UTC),
    ]
    assert cloud.join_requests(chat_id, invite_hash=invite.hash) == requests
    assert cloud.invite_importers(chat_id, requested=True) == requests
    assert cloud.chat_invites(chat_id)[0].requested == 2
    assert cloud.invite_importers(chat_id, requested=False) == ()


def test_pending_join_requests_are_counted_only_for_viewers_who_may_approve(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS, BETO)
    cloud.edit_admin(chat_id, CARLOS, FakeAdminRights(invite=True))
    cloud.edit_admin(chat_id, BETO, POST)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)
    assert cloud.chat(chat_id).pending_join_requests == 0

    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=DANI)

    assert cloud.chat(chat_id).pending_join_requests == 1
    assert cloud.chat(chat_id, actor=CARLOS).pending_join_requests == 1
    assert cloud.chat(chat_id, actor=BETO).pending_join_requests == 0
    cloud.edit_admin(chat_id, BETO, None)
    assert cloud.chat(chat_id, actor=BETO).pending_join_requests == 0


def test_chat_signature_changes_when_a_join_request_arrives(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)
    before = cloud.chat_signature(chat_id)

    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)

    assert before is not None
    assert cloud.chat_signature(chat_id) != before


def test_approved_join_request_makes_a_subscriber_who_can_be_promoted(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)

    cloud.hide_join_request(chat_id, CARLOS, approved=True)

    assert cloud.chat(chat_id, actor=CARLOS).role == ChatRole.SUBSCRIBER
    assert chat_id in dialog_ids(cloud, CARLOS)
    assert cloud.join_requests(chat_id) == ()
    assert cloud.chat(chat_id).pending_join_requests == 0
    importers = cloud.invite_importers(chat_id)
    assert [(row.user_id, row.invite_hash, row.approved_by) for row in importers] == [(CARLOS, invite.hash, ANA)]
    assert cloud.chat_invites(chat_id)[0].requested == 0

    cloud.edit_admin(chat_id, CARLOS, POST)
    posted = cloud.post_message(chat_id, document=note("manifiesto.bin"), actor=CARLOS)
    assert posted.from_id == CARLOS
    assert cloud.document_path(chat_id, posted.id).is_file()


def test_dismissed_join_request_leaves_the_account_outside(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)

    cloud.hide_join_request(chat_id, CARLOS, approved=False)

    assert cloud.join_requests(chat_id) == ()
    assert cloud.invite_importers(chat_id) == ()
    with raises_reason(CHANNEL_PRIVATE):
        cloud.read_chat(chat_id, actor=CARLOS)
    with raises_reason(HIDE_REQUESTER_MISSING):
        cloud.hide_join_request(chat_id, CARLOS, approved=True)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)
    assert [row.user_id for row in cloud.join_requests(chat_id)] == [CARLOS]


def test_hiding_a_missing_join_request_fails(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, BETO)

    with raises_reason(HIDE_REQUESTER_MISSING):
        cloud.hide_join_request(chat_id, DANI, approved=True)
    with raises_reason(HIDE_REQUESTER_MISSING):
        cloud.hide_join_request(chat_id, BETO, approved=False)


@pytest.mark.parametrize("carlos_rights", [None, POST], ids=["subscriber", "admin-without-invite"])
def test_join_requests_need_the_invite_right(cloud: FakeTelegramCloud, carlos_rights: FakeAdminRights | None) -> None:
    chat_id = make_channel(cloud, CARLOS)
    if carlos_rights is not None:
        cloud.edit_admin(chat_id, CARLOS, carlos_rights)
    invite = cloud.export_chat_invite(chat_id, request_needed=True)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(invite.hash, actor=DANI)

    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.join_requests(chat_id, actor=CARLOS)
    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.invite_importers(chat_id, actor=CARLOS)
    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.hide_join_request(chat_id, DANI, approved=True, actor=CARLOS)
    assert [row.user_id for row in cloud.join_requests(chat_id)] == [DANI]


# Removal, leaving and deletion -------------------------------------------------------------------------------


def test_removed_account_loses_access_to_the_channel(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)
    cloud.edit_admin(chat_id, CARLOS, POST)
    old = cloud.post_message(chat_id, document=note(), actor=CARLOS)
    cloud.add_to_folder("Bento", [chat_id], actor=CARLOS)
    cloud.add_to_folder("Bento", [chat_id])

    cloud.edit_admin(chat_id, CARLOS, None)
    cloud.edit_banned(chat_id, CARLOS, view_messages=True)

    with raises_reason(CHANNEL_PRIVATE):
        cloud.read_chat(chat_id, actor=CARLOS)
    with raises_reason(CHANNEL_PRIVATE):
        cloud.post_message(chat_id, text="¿Sigo aquí?", actor=CARLOS)
    with raises_reason(CHANNEL_PRIVATE):
        cloud.document_path(chat_id, old.id, actor=CARLOS)
    assert chat_id not in dialog_ids(cloud, CARLOS)
    assert chat_id not in cloud.folders(actor=CARLOS).get("Bento", ())
    assert cloud.folders()["Bento"] == (chat_id,)
    assert CARLOS not in {row.user_id for row in cloud.participants(chat_id)}
    assert cloud.chat(chat_id).participants_count == 1


def test_banned_account_cannot_rejoin_until_the_ban_is_lifted(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud)
    invite = cloud.export_chat_invite(chat_id)
    cloud.import_chat_invite(invite.hash, actor=CARLOS)
    cloud.edit_banned(chat_id, CARLOS)

    with raises_reason(CHANNEL_PRIVATE):
        cloud.import_chat_invite(invite.hash, actor=CARLOS)

    cloud.edit_banned(chat_id, CARLOS, view_messages=False)
    joined = cloud.import_chat_invite(invite.hash, actor=CARLOS)
    assert joined.role == ChatRole.SUBSCRIBER
    assert chat_id in dialog_ids(cloud, CARLOS)


def test_ban_rules(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS, BETO, DANI)
    cloud.edit_admin(chat_id, CARLOS, FakeAdminRights(ban=True))
    cloud.edit_admin(chat_id, DANI, POST)

    with raises_reason(USER_ADMIN_INVALID):
        cloud.edit_banned(chat_id, ANA, actor=CARLOS)
    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.edit_banned(chat_id, CARLOS, actor=BETO)
    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.edit_banned(chat_id, BETO, actor=DANI)
    assert {row.user_id for row in cloud.participants(chat_id)} == {ANA, CARLOS, BETO, DANI}

    cloud.edit_banned(chat_id, BETO, actor=CARLOS)
    with raises_reason(CHANNEL_PRIVATE):
        cloud.read_chat(chat_id, actor=BETO)


def test_member_leaves_the_channel(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)
    cloud.add_to_folder("Bento", [chat_id], actor=CARLOS)

    cloud.leave_channel(chat_id, actor=CARLOS)

    assert chat_id not in dialog_ids(cloud, CARLOS)
    assert chat_id not in cloud.folders(actor=CARLOS).get("Bento", ())
    with raises_reason(CHANNEL_PRIVATE):
        cloud.read_chat(chat_id, actor=CARLOS)
    with raises_reason(USER_NOT_PARTICIPANT):
        cloud.leave_channel(chat_id, actor=CARLOS)
    assert cloud.chat(chat_id).participants_count == 1


def test_creator_cannot_leave(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)

    with raises_reason(USER_CREATOR):
        cloud.leave_channel(chat_id)
    assert cloud.chat(chat_id).role == ChatRole.CREATOR


@pytest.mark.parametrize("carlos_rights", [None, FakeAdminRights.full()], ids=["subscriber", "full-admin"])
def test_only_the_creator_deletes_a_channel(cloud: FakeTelegramCloud, carlos_rights: FakeAdminRights | None) -> None:
    chat_id = make_channel(cloud, CARLOS)
    if carlos_rights is not None:
        cloud.edit_admin(chat_id, CARLOS, carlos_rights)

    with raises_reason(CHAT_ADMIN_REQUIRED):
        cloud.delete_channel(chat_id, actor=CARLOS)
    assert cloud.chat(chat_id).title == "Bóveda familiar"


def test_deleted_channel_disappears_for_everyone(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)
    cloud.edit_admin(chat_id, CARLOS, POST)
    document = cloud.post_message(chat_id, document=note())
    cloud.post_message(chat_id, document=note("otra.txt"), actor=CARLOS)
    file = cloud.document_path(chat_id, document.id)
    open_link = cloud.export_chat_invite(chat_id)
    request_link = cloud.export_chat_invite(chat_id, request_needed=True)
    with raises_reason(INVITE_REQUEST_SENT):
        cloud.import_chat_invite(request_link.hash, actor=DANI)
    cloud.add_to_folder("Bento", [chat_id])
    cloud.add_to_folder("Bento", [chat_id], actor=CARLOS)

    cloud.delete_channel(chat_id)

    for user_id in (ANA, CARLOS):
        with raises_reason(CHANNEL_PRIVATE):
            cloud.read_chat(chat_id, actor=user_id)
        with raises_reason(CHANNEL_PRIVATE):
            cloud.post_message(chat_id, text="Hola", actor=user_id)
        assert chat_id not in dialog_ids(cloud, user_id)
        assert chat_id not in cloud.folders(actor=user_id).get("Bento", ())
    with raises_reason(CHANNEL_PRIVATE):
        cloud.read_chat(chat_id, actor=DANI)
    for link in (open_link, request_link):
        with raises_reason(INVITE_HASH_INVALID):
            cloud.check_chat_invite(link.hash, actor=BETO)
        with raises_reason(INVITE_HASH_INVALID):
            cloud.import_chat_invite(link.hash, actor=BETO)
    assert not file.exists()
    assert not file.parent.exists() or not any(file.parent.iterdir())


# Per-viewer state --------------------------------------------------------------------------------------------


def test_mute_and_archive_are_per_viewer(cloud: FakeTelegramCloud) -> None:
    chat_id = make_channel(cloud, CARLOS)

    carlos = cloud.update_chat(chat_id, muted=True, archived=True, actor=CARLOS)

    assert (carlos.muted, carlos.archived) == (True, True)
    ana = cloud.chat(chat_id)
    assert (ana.muted, ana.archived) == (False, False)
    assert (cloud.chat(chat_id, actor=CARLOS).muted, cloud.chat(chat_id, actor=CARLOS).archived) == (True, True)

    cloud.update_chat(chat_id, muted=True)
    cloud.update_chat(chat_id, archived=False, muted=False, actor=CARLOS)
    assert cloud.chat(chat_id).muted is True
    assert (cloud.chat(chat_id, actor=CARLOS).muted, cloud.chat(chat_id, actor=CARLOS).archived) == (False, False)
