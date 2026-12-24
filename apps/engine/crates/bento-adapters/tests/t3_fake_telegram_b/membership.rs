//! Broadcast channel rules of the fake cloud (rights, admins, participants,
//! invite links, join requests, bans, leaving, deletion, per-viewer state).
//!
//! `test_channel_permission_matrix` is covered by `fake_telegram::membership::tests::channel_permission_matrix`.

use std::path::Path;

use chrono::Duration;

use bento_adapters::fake_telegram::cloud::datetime_from_seconds;
use bento_adapters::fake_telegram::model::{
    CHANNEL_PRIVATE, CHAT_ADMIN_REQUIRED, CHAT_WRITE_FORBIDDEN, HIDE_REQUESTER_MISSING, INVITE_HASH_EXPIRED,
    INVITE_HASH_INVALID, INVITE_REQUEST_SENT, MESSAGE_AUTHOR_REQUIRED, MESSAGE_DELETE_FORBIDDEN, RIGHT_FORBIDDEN,
    USER_ADMIN_INVALID, USER_ALREADY_PARTICIPANT, USER_CREATOR, USER_KICKED, USER_NOT_PARTICIPANT,
};
use bento_adapters::fake_telegram::{ChatRole, ExportInviteOptions, FakeAdminRights, FakeTelegramCloud};

use crate::support::{ANA, BETO, CARLOS, DANI, ManualClock, START, dialog_ids, expect_reason, note, text};

fn post() -> FakeAdminRights {
    FakeAdminRights {
        post: true,
        ..FakeAdminRights::default()
    }
}

fn rights(configure: impl FnOnce(&mut FakeAdminRights)) -> FakeAdminRights {
    let mut rights = FakeAdminRights::default();
    configure(&mut rights);
    rights
}

fn cloud_at(directory: &Path) -> (FakeTelegramCloud, ManualClock) {
    let clock = ManualClock::new(START);
    (FakeTelegramCloud::with_clock(directory, clock.clock()), clock)
}

/// A broadcast channel Ana creates, with `members` invited as subscribers.
fn make_channel(cloud: &FakeTelegramCloud, members: &[i64]) -> i64 {
    let chat = cloud
        .create_channel("Bóveda familiar", "Fotos de la familia", true, None)
        .unwrap();
    if !members.is_empty() {
        cloud.invite_to_channel(chat.id, members, None).unwrap();
    }
    chat.id
}

fn request_link() -> ExportInviteOptions {
    ExportInviteOptions {
        request_needed: true,
        ..ExportInviteOptions::default()
    }
}

fn folder(cloud: &FakeTelegramCloud, actor: Option<i64>) -> Vec<i64> {
    cloud.folders(actor).unwrap().get("Bento").cloned().unwrap_or_default()
}

fn participant_ids(cloud: &FakeTelegramCloud, chat_id: i64, actor: Option<i64>) -> Vec<i64> {
    let mut ids: Vec<i64> = cloud
        .participants(chat_id, actor)
        .unwrap()
        .into_iter()
        .map(|row| row.user_id)
        .collect();
    ids.sort_unstable();
    ids
}

fn message_ids(cloud: &FakeTelegramCloud, chat_id: i64) -> Vec<i64> {
    cloud
        .read_chat(chat_id, None)
        .unwrap()
        .1
        .iter()
        .map(|item| item.id)
        .collect()
}

#[test]
fn admin_with_post_manages_only_its_own_messages() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);
    cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();
    let ana_message = cloud.post_message(chat_id, &text("De Ana"), None).unwrap();

    let document = cloud.post_message(chat_id, &note("factura.pdf"), Some(CARLOS)).unwrap();
    let hello = cloud.post_message(chat_id, &text("Hola"), Some(CARLOS)).unwrap();
    let edited = cloud
        .edit_message(chat_id, hello.id, Some("Hola de nuevo"), None, Some(CARLOS))
        .unwrap();

    assert_eq!(ana_message.from_id, Some(ANA));
    assert_eq!(document.from_id, Some(CARLOS));
    assert_eq!(document.media.as_ref().unwrap().filename, "factura.pdf");
    let path = cloud.document_path(chat_id, document.id, Some(CARLOS)).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"contenido cifrado");
    assert_eq!(edited.text.as_deref(), Some("Hola de nuevo"));
    assert_eq!(edited.from_id, Some(CARLOS));
    expect_reason(
        cloud.edit_message(chat_id, ana_message.id, Some("Hackeado"), None, Some(CARLOS)),
        MESSAGE_AUTHOR_REQUIRED,
    );
    expect_reason(
        cloud.delete_messages(chat_id, &[ana_message.id], Some(CARLOS)),
        MESSAGE_DELETE_FORBIDDEN,
    );
    expect_reason(
        cloud.delete_messages(chat_id, &[document.id, ana_message.id], Some(CARLOS)),
        MESSAGE_DELETE_FORBIDDEN,
    );
    assert_eq!(
        message_ids(&cloud, chat_id),
        vec![ana_message.id, document.id, hello.id]
    );
    assert_eq!(
        cloud.message(chat_id, ana_message.id, None).unwrap(),
        Some(ana_message.clone())
    );

    assert_eq!(
        cloud
            .delete_messages(chat_id, &[document.id, hello.id], Some(CARLOS))
            .unwrap(),
        2
    );
    assert_eq!(message_ids(&cloud, chat_id), vec![ana_message.id]);
}

#[test]
fn reactions_are_one_per_account() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);
    let message_id = cloud.post_message(chat_id, &text("Foto"), None).unwrap().id;

    cloud.set_reaction(chat_id, message_id, "👍", None).unwrap();
    cloud.set_reaction(chat_id, message_id, "❤️", Some(CARLOS)).unwrap();
    let both = cloud.message(chat_id, message_id, None).unwrap().unwrap();
    cloud.set_reaction(chat_id, message_id, "🔥", Some(CARLOS)).unwrap();
    let replaced = cloud.message(chat_id, message_id, None).unwrap().unwrap();
    cloud.set_reaction(chat_id, message_id, "", Some(CARLOS)).unwrap();
    let removed = cloud.message(chat_id, message_id, None).unwrap().unwrap();

    let sorted = |mut pairs: Vec<(i64, String)>| {
        pairs.sort();
        pairs
    };
    assert_eq!(
        sorted(both.user_reactions.clone()),
        vec![(ANA, "👍".to_owned()), (CARLOS, "❤️".to_owned())]
    );
    let mut emojis = both.reactions.clone();
    emojis.sort();
    let mut expected = vec!["👍".to_owned(), "❤️".to_owned()];
    expected.sort();
    assert_eq!(emojis, expected);
    assert_eq!(
        sorted(replaced.user_reactions.clone()),
        vec![(ANA, "👍".to_owned()), (CARLOS, "🔥".to_owned())]
    );
    assert_eq!(replaced.reactions.len(), 2);
    assert_eq!(removed.user_reactions, vec![(ANA, "👍".to_owned())]);
    assert_eq!(removed.reactions, vec!["👍".to_owned()]);
}

// Admin management ------------------------------------------------------------------------------------------------

#[test]
fn only_creator_or_add_admins_may_edit_admins() {
    for carlos_rights in [None, Some(post())] {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
        if let Some(rights) = carlos_rights {
            cloud.edit_admin(chat_id, CARLOS, Some(&rights), None).unwrap();
        }

        expect_reason(
            cloud.edit_admin(chat_id, BETO, Some(&post()), Some(CARLOS)),
            CHAT_ADMIN_REQUIRED,
        );
        assert_eq!(
            cloud.chat(chat_id, Some(BETO)).unwrap().role,
            Some(ChatRole::Subscriber)
        );
    }
}

#[test]
fn edit_admin_adds_whom_it_promotes_and_rejects_the_banned_and_the_creator() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);
    let manager = rights(|rights| {
        rights.add_admins = true;
        rights.post = true;
    });
    cloud.edit_admin(chat_id, CARLOS, Some(&manager), None).unwrap();

    // Nobody is added to be left without rights.
    expect_reason(cloud.edit_admin(chat_id, DANI, None, None), USER_NOT_PARTICIPANT);
    expect_reason(
        cloud.edit_admin(chat_id, DANI, Some(&FakeAdminRights::default()), None),
        USER_NOT_PARTICIPANT,
    );
    let added = cloud.edit_admin(chat_id, DANI, Some(&post()), None).unwrap();
    assert_eq!(added.role, ChatRole::Admin);
    assert!(dialog_ids(&cloud, DANI).contains(&chat_id));
    cloud.edit_banned(chat_id, DANI, true, None, None).unwrap();
    expect_reason(cloud.edit_admin(chat_id, DANI, Some(&post()), None), USER_KICKED);
    expect_reason(
        cloud.edit_admin(chat_id, ANA, Some(&post()), Some(CARLOS)),
        USER_CREATOR,
    );
    expect_reason(cloud.edit_admin(chat_id, ANA, None, None), USER_CREATOR);
}

#[test]
fn admin_grants_only_rights_it_has() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
    let manager = rights(|rights| {
        rights.add_admins = true;
        rights.post = true;
    });
    cloud.edit_admin(chat_id, CARLOS, Some(&manager), None).unwrap();

    let promoted = cloud.edit_admin(chat_id, BETO, Some(&post()), Some(CARLOS)).unwrap();
    let post_edit = rights(|rights| {
        rights.post = true;
        rights.edit = true;
    });
    expect_reason(
        cloud.edit_admin(chat_id, BETO, Some(&post_edit), Some(CARLOS)),
        RIGHT_FORBIDDEN,
    );

    assert_eq!(
        (promoted.user_id, promoted.role, promoted.promoted_by),
        (BETO, ChatRole::Admin, Some(CARLOS))
    );
    assert_eq!(promoted.admin_rights, Some(post()));
    assert_eq!(cloud.chat(chat_id, Some(BETO)).unwrap().admin_rights, Some(post()));
    cloud.post_message(chat_id, &text("Hola"), Some(BETO)).unwrap();
}

#[test]
fn admin_cannot_edit_admins_promoted_by_someone_else() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
    let manager = rights(|rights| {
        rights.add_admins = true;
        rights.post = true;
    });
    cloud.edit_admin(chat_id, CARLOS, Some(&manager), None).unwrap();
    cloud.edit_admin(chat_id, BETO, Some(&post()), None).unwrap();

    expect_reason(cloud.edit_admin(chat_id, BETO, None, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
    assert_eq!(cloud.chat(chat_id, Some(BETO)).unwrap().role, Some(ChatRole::Admin));

    let demoted = cloud.edit_admin(chat_id, BETO, None, None).unwrap();
    assert_eq!(demoted.role, ChatRole::Subscriber);
}

#[test]
fn demoting_an_admin_makes_it_a_subscriber() {
    for demotion in [None, Some(FakeAdminRights::default())] {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS]);
        cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();
        let own = cloud.post_message(chat_id, &text("Mío"), Some(CARLOS)).unwrap();

        let demoted = cloud.edit_admin(chat_id, CARLOS, demotion.as_ref(), None).unwrap();

        assert_eq!(
            (demoted.role, demoted.admin_rights, demoted.promoted_by),
            (ChatRole::Subscriber, None, None)
        );
        let view = cloud.chat(chat_id, Some(CARLOS)).unwrap();
        assert_eq!(
            (view.role, view.admin_rights, view.creator),
            (Some(ChatRole::Subscriber), None, false)
        );
        expect_reason(
            cloud.post_message(chat_id, &text("Otro"), Some(CARLOS)),
            CHAT_WRITE_FORBIDDEN,
        );
        expect_reason(
            cloud.edit_message(chat_id, own.id, Some("Cambio"), None, Some(CARLOS)),
            MESSAGE_AUTHOR_REQUIRED,
        );
    }
}

#[test]
fn chat_view_reports_role_and_rights_per_viewer() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
    cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();

    let ana = cloud.chat(chat_id, None).unwrap();
    let carlos = cloud.chat(chat_id, Some(CARLOS)).unwrap();
    let beto = cloud.chat(chat_id, Some(BETO)).unwrap();

    assert_eq!(
        (ana.role, ana.creator, ana.admin_rights),
        (Some(ChatRole::Creator), true, Some(FakeAdminRights::full()))
    );
    assert_eq!(
        (carlos.role, carlos.creator, carlos.admin_rights),
        (Some(ChatRole::Admin), false, Some(post()))
    );
    assert_eq!(
        (beto.role, beto.creator, beto.admin_rights),
        (Some(ChatRole::Subscriber), false, None)
    );
    assert!(ana.broadcast && carlos.broadcast && beto.broadcast);
    assert_eq!(
        [
            ana.participants_count,
            carlos.participants_count,
            beto.participants_count
        ],
        [3, 3, 3]
    );
    expect_reason(cloud.chat(chat_id, Some(DANI)), CHANNEL_PRIVATE);
}

// Participants ----------------------------------------------------------------------------------------------------

#[test]
fn participants_list_roles_promoters_and_contacts_relative_to_viewer() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS, DANI]);
    let manager = rights(|rights| {
        rights.add_admins = true;
        rights.invite = true;
        rights.post = true;
    });
    cloud.edit_admin(chat_id, CARLOS, Some(&manager), None).unwrap();
    cloud.invite_to_channel(chat_id, &[BETO], Some(CARLOS)).unwrap();
    cloud.edit_admin(chat_id, BETO, Some(&post()), Some(CARLOS)).unwrap();

    let rows = cloud.participants(chat_id, None).unwrap();
    let row = |user_id: i64| rows.iter().find(|row| row.user_id == user_id).unwrap();
    let from_carlos = cloud.participants(chat_id, Some(CARLOS)).unwrap();
    let carlos_contact = |user_id: i64| from_carlos.iter().find(|row| row.user_id == user_id).unwrap().contact;

    assert_eq!(rows.len(), 4);
    assert_eq!(row(ANA).role, ChatRole::Creator);
    assert_eq!(row(CARLOS).role, ChatRole::Admin);
    assert_eq!(row(BETO).role, ChatRole::Admin);
    assert_eq!(row(DANI).role, ChatRole::Subscriber);
    assert_eq!(
        [
            row(ANA).promoted_by,
            row(CARLOS).promoted_by,
            row(BETO).promoted_by,
            row(DANI).promoted_by
        ],
        [None, Some(ANA), Some(CARLOS), None]
    );
    assert_eq!(
        (row(CARLOS).inviter_id, row(BETO).inviter_id, row(DANI).inviter_id),
        (Some(ANA), Some(CARLOS), Some(ANA))
    );
    assert_eq!(row(ANA).admin_rights, Some(FakeAdminRights::full()));
    assert_eq!(row(BETO).admin_rights, Some(post()));
    assert_eq!(row(DANI).admin_rights, None);
    assert_eq!(
        [
            row(ANA).contact,
            row(CARLOS).contact,
            row(BETO).contact,
            row(DANI).contact
        ],
        [false, true, true, false]
    );
    assert_eq!(
        [
            carlos_contact(ANA),
            carlos_contact(CARLOS),
            carlos_contact(BETO),
            carlos_contact(DANI)
        ],
        [true, false, true, false]
    );
    assert_eq!(
        participant_ids(&cloud, chat_id, Some(BETO)),
        participant_ids(&cloud, chat_id, None)
    );
}

#[test]
fn subscribers_cannot_list_broadcast_participants() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);

    expect_reason(cloud.participants(chat_id, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
    expect_reason(cloud.participants(chat_id, Some(DANI)), CHANNEL_PRIVATE);
}

// Invite links ----------------------------------------------------------------------------------------------------

#[test]
fn export_chat_invite_returns_a_link_with_its_options() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let expires = cloud.now() + Duration::days(1);

    let invite = cloud
        .export_chat_invite(
            chat_id,
            &ExportInviteOptions {
                request_needed: true,
                expire_date: Some(expires),
                usage_limit: Some(5),
                title: Some("Fam".to_owned()),
            },
            None,
        )
        .unwrap();

    assert_eq!(invite.link(), format!("https://t.me/+{}", invite.hash));
    assert_eq!(
        (invite.chat_id, invite.admin_id, invite.title.as_deref()),
        (chat_id, ANA, Some("Fam"))
    );
    assert_eq!(
        (invite.request_needed, invite.expire_date, invite.usage_limit),
        (true, Some(expires), Some(5))
    );
    assert_eq!((invite.usage, invite.requested, invite.revoked), (0, 0, false));
    assert_eq!(invite.date, datetime_from_seconds(START));
    let other = cloud
        .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
        .unwrap();
    assert_ne!(other.hash, invite.hash);
}

#[test]
fn subscriber_cannot_export_invites() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);

    expect_reason(
        cloud.export_chat_invite(chat_id, &ExportInviteOptions::default(), Some(CARLOS)),
        CHAT_ADMIN_REQUIRED,
    );
    expect_reason(cloud.chat_invites(chat_id, false, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
}

#[test]
fn check_chat_invite_before_and_after_joining() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();

    let stranger = cloud.check_chat_invite(&invite.hash, Some(CARLOS)).unwrap();
    let member = cloud.check_chat_invite(&invite.hash, None).unwrap();

    assert!(!stranger.already_member);
    assert_eq!(stranger.chat_id, None);
    assert_eq!(
        (stranger.title.as_str(), stranger.about.as_str(), stranger.broadcast),
        ("Bóveda familiar", "Fotos de la familia", true)
    );
    assert_eq!((stranger.request_needed, stranger.participants_count), (true, 1));
    assert!(member.already_member);
    assert_eq!(member.chat_id, Some(chat_id));
    assert_eq!(member.title, "Bóveda familiar");
}

#[test]
fn unknown_invite_hash_is_invalid() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    make_channel(&cloud, &[]);

    expect_reason(
        cloud.check_chat_invite("no-such-hash", Some(CARLOS)),
        INVITE_HASH_INVALID,
    );
    expect_reason(
        cloud.import_chat_invite("no-such-hash", Some(CARLOS)),
        INVITE_HASH_INVALID,
    );
}

#[test]
fn unusable_links_are_expired() {
    for cause in ["revoked", "expired", "usage_limit"] {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, clock) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[]);
        let options = ExportInviteOptions {
            expire_date: (cause == "expired").then(|| cloud.now() + Duration::hours(1)),
            usage_limit: (cause == "usage_limit").then_some(1),
            ..ExportInviteOptions::default()
        };
        let invite = cloud.export_chat_invite(chat_id, &options, None).unwrap();
        assert!(
            !cloud
                .check_chat_invite(&invite.hash, Some(CARLOS))
                .unwrap()
                .already_member
        );

        match cause {
            "revoked" => assert!(cloud.revoke_chat_invite(chat_id, &invite.hash, None).unwrap().revoked),
            "expired" => clock.advance(3601.0),
            _ => {
                cloud.import_chat_invite(&invite.hash, Some(BETO)).unwrap();
            }
        }

        expect_reason(cloud.check_chat_invite(&invite.hash, Some(CARLOS)), INVITE_HASH_EXPIRED);
        expect_reason(
            cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
            INVITE_HASH_EXPIRED,
        );
        assert!(!participant_ids(&cloud, chat_id, None).contains(&CARLOS), "{cause}");
    }
}

#[test]
fn chat_invites_list_active_or_revoked_links() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let titled = |title: &str| ExportInviteOptions {
        title: Some(title.to_owned()),
        ..ExportInviteOptions::default()
    };
    let kept = cloud.export_chat_invite(chat_id, &titled("Activo"), None).unwrap();
    let gone = cloud.export_chat_invite(chat_id, &titled("Viejo"), None).unwrap();
    cloud.revoke_chat_invite(chat_id, &gone.hash, None).unwrap();

    let hashes = |revoked: bool| -> Vec<String> {
        cloud
            .chat_invites(chat_id, revoked, None)
            .unwrap()
            .into_iter()
            .map(|invite| invite.hash)
            .collect()
    };
    assert_eq!(hashes(false), vec![kept.hash]);
    assert_eq!(hashes(true), vec![gone.hash]);
}

#[test]
fn import_without_approval_joins_directly() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud
        .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
        .unwrap();
    assert!(!dialog_ids(&cloud, CARLOS).contains(&chat_id));

    let joined = cloud.import_chat_invite(&invite.hash, Some(CARLOS)).unwrap();

    assert_eq!(
        (joined.id, joined.role, joined.participants_count),
        (chat_id, Some(ChatRole::Subscriber), 2)
    );
    assert!(dialog_ids(&cloud, CARLOS).contains(&chat_id));
    assert_eq!(cloud.chat_invites(chat_id, false, None).unwrap()[0].usage, 1);
    let importers = cloud.invite_importers(chat_id, false, None, None).unwrap();
    let rows: Vec<_> = importers
        .iter()
        .map(|row| (row.user_id, row.requested, row.invite_hash.clone(), row.approved_by))
        .collect();
    assert_eq!(rows, vec![(CARLOS, false, Some(invite.hash.clone()), None)]);
    assert!(importers[0].contact);
    assert!(cloud.join_requests(chat_id, None, None).unwrap().is_empty());
    expect_reason(
        cloud.post_message(chat_id, &text("Hola"), Some(CARLOS)),
        CHAT_WRITE_FORBIDDEN,
    );
}

#[test]
fn importing_a_link_as_a_member_is_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud
        .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
        .unwrap();
    cloud.import_chat_invite(&invite.hash, Some(CARLOS)).unwrap();

    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        USER_ALREADY_PARTICIPANT,
    );
    expect_reason(cloud.import_chat_invite(&invite.hash, None), USER_ALREADY_PARTICIPANT);
    assert_eq!(cloud.chat_invites(chat_id, false, None).unwrap()[0].usage, 1);
}

// Join requests ---------------------------------------------------------------------------------------------------

#[test]
fn request_link_files_one_request_without_joining() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();

    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        INVITE_REQUEST_SENT,
    );
    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        INVITE_REQUEST_SENT,
    );

    expect_reason(cloud.read_chat(chat_id, Some(CARLOS)), CHANNEL_PRIVATE);
    assert!(!dialog_ids(&cloud, CARLOS).contains(&chat_id));
    let requesters: Vec<i64> = cloud
        .join_requests(chat_id, None, None)
        .unwrap()
        .iter()
        .map(|row| row.user_id)
        .collect();
    assert_eq!(requesters, vec![CARLOS]);
    assert_eq!(cloud.chat(chat_id, None).unwrap().participants_count, 1);
    assert!(
        !cloud
            .check_chat_invite(&invite.hash, Some(CARLOS))
            .unwrap()
            .already_member
    );
}

#[test]
fn join_requests_list_newest_first_with_details() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, clock) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();
    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        INVITE_REQUEST_SENT,
    );
    clock.advance(60.0);
    expect_reason(cloud.import_chat_invite(&invite.hash, Some(DANI)), INVITE_REQUEST_SENT);

    let requests = cloud.join_requests(chat_id, None, None).unwrap();

    let rows: Vec<_> = requests
        .iter()
        .map(|row| (row.user_id, row.requested, row.invite_hash.clone(), row.contact))
        .collect();
    assert_eq!(
        rows,
        vec![
            (DANI, true, Some(invite.hash.clone()), false),
            (CARLOS, true, Some(invite.hash.clone()), true),
        ]
    );
    let dates: Vec<_> = requests.iter().map(|row| row.date).collect();
    assert_eq!(
        dates,
        vec![datetime_from_seconds(START + 60.0), datetime_from_seconds(START)]
    );
    assert_eq!(
        cloud.join_requests(chat_id, Some(&invite.hash), None).unwrap(),
        requests
    );
    assert_eq!(cloud.invite_importers(chat_id, true, None, None).unwrap(), requests);
    assert_eq!(cloud.chat_invites(chat_id, false, None).unwrap()[0].requested, 2);
    assert!(cloud.invite_importers(chat_id, false, None, None).unwrap().is_empty());
}

#[test]
fn pending_join_requests_are_counted_only_for_viewers_who_may_approve() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
    cloud
        .edit_admin(chat_id, CARLOS, Some(&rights(|rights| rights.invite = true)), None)
        .unwrap();
    cloud.edit_admin(chat_id, BETO, Some(&post()), None).unwrap();
    let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();
    assert_eq!(cloud.chat(chat_id, None).unwrap().pending_join_requests, 0);

    expect_reason(cloud.import_chat_invite(&invite.hash, Some(DANI)), INVITE_REQUEST_SENT);

    assert_eq!(cloud.chat(chat_id, None).unwrap().pending_join_requests, 1);
    assert_eq!(cloud.chat(chat_id, Some(CARLOS)).unwrap().pending_join_requests, 1);
    assert_eq!(cloud.chat(chat_id, Some(BETO)).unwrap().pending_join_requests, 0);
    cloud.edit_admin(chat_id, BETO, None, None).unwrap();
    assert_eq!(cloud.chat(chat_id, Some(BETO)).unwrap().pending_join_requests, 0);
}

#[test]
fn chat_signature_changes_when_a_join_request_arrives() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();
    let before = cloud.chat_signature(chat_id, None).unwrap();

    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        INVITE_REQUEST_SENT,
    );

    assert!(before.is_some());
    assert_ne!(cloud.chat_signature(chat_id, None).unwrap(), before);
}

#[test]
fn approved_join_request_makes_a_subscriber_who_can_be_promoted() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();
    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        INVITE_REQUEST_SENT,
    );

    cloud.hide_join_request(chat_id, CARLOS, true, None).unwrap();

    assert_eq!(
        cloud.chat(chat_id, Some(CARLOS)).unwrap().role,
        Some(ChatRole::Subscriber)
    );
    assert!(dialog_ids(&cloud, CARLOS).contains(&chat_id));
    assert!(cloud.join_requests(chat_id, None, None).unwrap().is_empty());
    assert_eq!(cloud.chat(chat_id, None).unwrap().pending_join_requests, 0);
    let importers: Vec<_> = cloud
        .invite_importers(chat_id, false, None, None)
        .unwrap()
        .into_iter()
        .map(|row| (row.user_id, row.invite_hash, row.approved_by))
        .collect();
    assert_eq!(importers, vec![(CARLOS, Some(invite.hash.clone()), Some(ANA))]);
    assert_eq!(cloud.chat_invites(chat_id, false, None).unwrap()[0].requested, 0);

    cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();
    let posted = cloud
        .post_message(chat_id, &note("manifiesto.bin"), Some(CARLOS))
        .unwrap();
    assert_eq!(posted.from_id, Some(CARLOS));
    assert!(cloud.document_path(chat_id, posted.id, None).unwrap().is_file());
}

#[test]
fn dismissed_join_request_leaves_the_account_outside() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();
    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        INVITE_REQUEST_SENT,
    );

    cloud.hide_join_request(chat_id, CARLOS, false, None).unwrap();

    assert!(cloud.join_requests(chat_id, None, None).unwrap().is_empty());
    assert!(cloud.invite_importers(chat_id, false, None, None).unwrap().is_empty());
    expect_reason(cloud.read_chat(chat_id, Some(CARLOS)), CHANNEL_PRIVATE);
    expect_reason(
        cloud.hide_join_request(chat_id, CARLOS, true, None),
        HIDE_REQUESTER_MISSING,
    );
    expect_reason(
        cloud.import_chat_invite(&invite.hash, Some(CARLOS)),
        INVITE_REQUEST_SENT,
    );
    let requesters: Vec<i64> = cloud
        .join_requests(chat_id, None, None)
        .unwrap()
        .iter()
        .map(|row| row.user_id)
        .collect();
    assert_eq!(requesters, vec![CARLOS]);
}

#[test]
fn hiding_a_missing_join_request_fails() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[BETO]);

    expect_reason(
        cloud.hide_join_request(chat_id, DANI, true, None),
        HIDE_REQUESTER_MISSING,
    );
    expect_reason(
        cloud.hide_join_request(chat_id, BETO, false, None),
        HIDE_REQUESTER_MISSING,
    );
}

#[test]
fn join_requests_need_the_invite_right() {
    for carlos_rights in [None, Some(post())] {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS]);
        if let Some(rights) = carlos_rights {
            cloud.edit_admin(chat_id, CARLOS, Some(&rights), None).unwrap();
        }
        let invite = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();
        expect_reason(cloud.import_chat_invite(&invite.hash, Some(DANI)), INVITE_REQUEST_SENT);

        expect_reason(cloud.join_requests(chat_id, None, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
        expect_reason(
            cloud.invite_importers(chat_id, false, None, Some(CARLOS)),
            CHAT_ADMIN_REQUIRED,
        );
        expect_reason(
            cloud.hide_join_request(chat_id, DANI, true, Some(CARLOS)),
            CHAT_ADMIN_REQUIRED,
        );
        let requesters: Vec<i64> = cloud
            .join_requests(chat_id, None, None)
            .unwrap()
            .iter()
            .map(|row| row.user_id)
            .collect();
        assert_eq!(requesters, vec![DANI]);
    }
}

// Removal, leaving and deletion -----------------------------------------------------------------------------------

#[test]
fn removed_account_loses_access_to_the_channel() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);
    cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();
    let old = cloud.post_message(chat_id, &note("nota.txt"), Some(CARLOS)).unwrap();
    cloud.add_to_folder("Bento", &[chat_id], Some(CARLOS)).unwrap();
    cloud.add_to_folder("Bento", &[chat_id], None).unwrap();

    cloud.edit_admin(chat_id, CARLOS, None, None).unwrap();
    cloud.edit_banned(chat_id, CARLOS, true, None, None).unwrap();

    expect_reason(cloud.read_chat(chat_id, Some(CARLOS)), CHANNEL_PRIVATE);
    expect_reason(
        cloud.post_message(chat_id, &text("¿Sigo aquí?"), Some(CARLOS)),
        CHANNEL_PRIVATE,
    );
    expect_reason(cloud.document_path(chat_id, old.id, Some(CARLOS)), CHANNEL_PRIVATE);
    assert!(!dialog_ids(&cloud, CARLOS).contains(&chat_id));
    assert!(!folder(&cloud, Some(CARLOS)).contains(&chat_id));
    assert_eq!(folder(&cloud, None), vec![chat_id]);
    assert!(!participant_ids(&cloud, chat_id, None).contains(&CARLOS));
    assert_eq!(cloud.chat(chat_id, None).unwrap().participants_count, 1);
}

#[test]
fn banned_account_cannot_rejoin_until_the_ban_is_lifted() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[]);
    let invite = cloud
        .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
        .unwrap();
    cloud.import_chat_invite(&invite.hash, Some(CARLOS)).unwrap();
    cloud.edit_banned(chat_id, CARLOS, true, None, None).unwrap();

    expect_reason(cloud.import_chat_invite(&invite.hash, Some(CARLOS)), CHANNEL_PRIVATE);

    cloud.edit_banned(chat_id, CARLOS, false, None, None).unwrap();
    let joined = cloud.import_chat_invite(&invite.hash, Some(CARLOS)).unwrap();
    assert_eq!(joined.role, Some(ChatRole::Subscriber));
    assert!(dialog_ids(&cloud, CARLOS).contains(&chat_id));
}

#[test]
fn ban_rules() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS, BETO, DANI]);
    cloud
        .edit_admin(chat_id, CARLOS, Some(&rights(|rights| rights.ban = true)), None)
        .unwrap();
    cloud.edit_admin(chat_id, DANI, Some(&post()), None).unwrap();

    expect_reason(
        cloud.edit_banned(chat_id, ANA, true, None, Some(CARLOS)),
        USER_ADMIN_INVALID,
    );
    expect_reason(
        cloud.edit_banned(chat_id, CARLOS, true, None, Some(BETO)),
        CHAT_ADMIN_REQUIRED,
    );
    expect_reason(
        cloud.edit_banned(chat_id, BETO, true, None, Some(DANI)),
        CHAT_ADMIN_REQUIRED,
    );
    assert_eq!(participant_ids(&cloud, chat_id, None), vec![ANA, CARLOS, BETO, DANI]);

    cloud.edit_banned(chat_id, BETO, true, None, Some(CARLOS)).unwrap();
    expect_reason(cloud.read_chat(chat_id, Some(BETO)), CHANNEL_PRIVATE);
}

#[test]
fn member_leaves_the_channel() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);
    cloud.add_to_folder("Bento", &[chat_id], Some(CARLOS)).unwrap();

    cloud.leave_channel(chat_id, Some(CARLOS)).unwrap();

    assert!(!dialog_ids(&cloud, CARLOS).contains(&chat_id));
    assert!(!folder(&cloud, Some(CARLOS)).contains(&chat_id));
    expect_reason(cloud.read_chat(chat_id, Some(CARLOS)), CHANNEL_PRIVATE);
    expect_reason(cloud.leave_channel(chat_id, Some(CARLOS)), USER_NOT_PARTICIPANT);
    assert_eq!(cloud.chat(chat_id, None).unwrap().participants_count, 1);
}

#[test]
fn creator_cannot_leave() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);

    expect_reason(cloud.leave_channel(chat_id, None), USER_CREATOR);
    assert_eq!(cloud.chat(chat_id, None).unwrap().role, Some(ChatRole::Creator));
}

#[test]
fn only_the_creator_deletes_a_channel() {
    for carlos_rights in [None, Some(FakeAdminRights::full())] {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS]);
        if let Some(rights) = carlos_rights {
            cloud.edit_admin(chat_id, CARLOS, Some(&rights), None).unwrap();
        }

        expect_reason(cloud.delete_channel(chat_id, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
        assert_eq!(cloud.chat(chat_id, None).unwrap().title, "Bóveda familiar");
    }
}

#[test]
fn deleted_channel_disappears_for_everyone() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);
    cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();
    let document = cloud.post_message(chat_id, &note("nota.txt"), None).unwrap();
    cloud.post_message(chat_id, &note("otra.txt"), Some(CARLOS)).unwrap();
    let file = cloud.document_path(chat_id, document.id, None).unwrap();
    let open_link = cloud
        .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
        .unwrap();
    let request = cloud.export_chat_invite(chat_id, &request_link(), None).unwrap();
    expect_reason(cloud.import_chat_invite(&request.hash, Some(DANI)), INVITE_REQUEST_SENT);
    cloud.add_to_folder("Bento", &[chat_id], None).unwrap();
    cloud.add_to_folder("Bento", &[chat_id], Some(CARLOS)).unwrap();

    cloud.delete_channel(chat_id, None).unwrap();

    for user_id in [ANA, CARLOS] {
        expect_reason(cloud.read_chat(chat_id, Some(user_id)), CHANNEL_PRIVATE);
        expect_reason(
            cloud.post_message(chat_id, &text("Hola"), Some(user_id)),
            CHANNEL_PRIVATE,
        );
        assert!(!dialog_ids(&cloud, user_id).contains(&chat_id));
        assert!(!folder(&cloud, Some(user_id)).contains(&chat_id));
    }
    expect_reason(cloud.read_chat(chat_id, Some(DANI)), CHANNEL_PRIVATE);
    for link in [&open_link, &request] {
        expect_reason(cloud.check_chat_invite(&link.hash, Some(BETO)), INVITE_HASH_INVALID);
        expect_reason(cloud.import_chat_invite(&link.hash, Some(BETO)), INVITE_HASH_INVALID);
    }
    assert!(!file.exists());
    let parent = file.parent().unwrap();
    assert!(!parent.exists() || std::fs::read_dir(parent).unwrap().next().is_none());
}

// Per-viewer state ------------------------------------------------------------------------------------------------

#[test]
fn mute_and_archive_are_per_viewer() {
    let directory = tempfile::tempdir().unwrap();
    let (cloud, _) = cloud_at(directory.path());
    let chat_id = make_channel(&cloud, &[CARLOS]);

    let carlos = cloud
        .update_chat(chat_id, Some(true), Some(true), Some(CARLOS))
        .unwrap();

    assert_eq!((carlos.muted, carlos.archived), (true, true));
    let ana = cloud.chat(chat_id, None).unwrap();
    assert_eq!((ana.muted, ana.archived), (false, false));
    let view = cloud.chat(chat_id, Some(CARLOS)).unwrap();
    assert_eq!((view.muted, view.archived), (true, true));

    cloud.update_chat(chat_id, Some(true), None, None).unwrap();
    cloud
        .update_chat(chat_id, Some(false), Some(false), Some(CARLOS))
        .unwrap();
    assert!(cloud.chat(chat_id, None).unwrap().muted);
    let view = cloud.chat(chat_id, Some(CARLOS)).unwrap();
    assert_eq!((view.muted, view.archived), (false, false));
}
