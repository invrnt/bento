//! Several accounts in one fake cloud (people, sign-in per account, per-account views,
//! legacy upgrade, remote proxy).
//!
//! `test_options_read_the_account_from_the_environment` is covered by
//! `fake_telegram::options::tests::options_read_the_account_and_flags_from_the_environment`.

use std::collections::{BTreeSet, HashSet};
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{Value, json};

use bento_adapters::fake_telegram::cloud::system_clock;
use bento_adapters::fake_telegram::remote::Wire;
use bento_adapters::fake_telegram::{
    AddAccountOptions, ChatRole, DocumentUpload, ExportInviteOptions, FAKE_LOGIN_CODE, FAKE_USER, FakeAdminRights,
    FakeCloud, FakeInvite, FakeInviteCheck, FakeInviteImporter, FakeParticipant, FakePerson, FakeTelegramAccount,
    FakeTelegramCloud, FakeTelegramSession, PostMessageOptions, RemoteFakeTelegramCloud, SEEDED_PEOPLE,
    make_http_server,
};
use bento_domain::account::LoginStep;
use bento_domain::telegram::{OutgoingFile, TelegramChat, TelegramChatKind};
use bento_domain::vault::{VaultChannelRole, VaultLayout, channel_about};
use bento_ports::key_store::TELEGRAM_SESSION;

use crate::support::{
    ANA, BETO, CARLOS, DANI, FAMILY_GROUP, MemoryKeyStore, account_device, account_device_with, device_with,
    expect_code, expect_reason, phone, sign_in, sign_in_as, test_options,
};

fn post() -> FakeAdminRights {
    FakeAdminRights {
        post: true,
        ..FakeAdminRights::default()
    }
}

fn write(path: &Path, payload: &[u8]) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, payload).unwrap();
    path.to_path_buf()
}

fn titles(chats: &[TelegramChat]) -> BTreeSet<String> {
    chats.iter().map(|chat| chat.title.clone()).collect()
}

// 1. Accounts -----------------------------------------------------------------------------------------------------

#[test]
fn people_are_the_four_seeded_accounts() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = FakeTelegramCloud::new(directory.path());

    let people = cloud.people().unwrap();
    assert_eq!(people, *SEEDED_PEOPLE);
    let shorts: Vec<&str> = people.iter().map(|person| person.short.as_str()).collect();
    assert_eq!(shorts, ["ana", "carlos", "beto", "dani"]);
    let ids: Vec<i64> = people.iter().map(|person| person.user_id).collect();
    assert_eq!(ids, [ANA, CARLOS, BETO, DANI]);
    let ana = cloud.person(ANA).unwrap();
    assert_eq!((ana.name.as_str(), ana.phone.as_str()), ("Ana Demo", "+573000000001"));
    assert!(!cloud.person(DANI).unwrap().photo);
    expect_code(cloud.person(123), "validation_failed");
}

#[test]
fn resolve_account_by_short_name_username_or_id() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = FakeTelegramCloud::new(directory.path());

    for reference in ["carlos", "CARLOS", " carlos ", "@carlosruiz", "carlosruiz", "777000002"] {
        assert_eq!(cloud.resolve_account(Some(reference)).unwrap(), CARLOS, "{reference}");
    }
    assert_eq!(cloud.resolve_account(Some("beto")).unwrap(), BETO);
    assert_eq!(cloud.resolve_account(Some("")).unwrap(), ANA);
    assert_eq!(cloud.resolve_account(None).unwrap(), ANA);
    for unknown in ["zoe", "999", "@nadie"] {
        expect_code(cloud.resolve_account(Some(unknown)), "validation_failed");
    }
}

#[test]
fn account_gives_display_name_and_masked_phone() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = FakeTelegramCloud::new(directory.path());

    let carlos = cloud.account(Some(CARLOS)).unwrap();
    assert_eq!(carlos.user_id, CARLOS);
    assert_eq!(carlos.display_name, "Carlos Ruiz");
    assert_eq!(carlos.username.as_deref(), Some("carlosruiz"));
    assert_eq!(carlos.phone_masked.as_deref(), Some("+57 ••• ••• 02"));
    assert_eq!(cloud.account(None).unwrap(), *FAKE_USER);
    assert_eq!(cloud.account(Some(ANA)).unwrap(), *FAKE_USER);
    assert_eq!(cloud.user(), *FAKE_USER);
    expect_code(cloud.account(Some(777000777)), "validation_failed");
}

#[tokio::test]
async fn add_account_is_idempotent_has_saved_messages_and_can_sign_in() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = FakeTelegramCloud::new(directory.path());
    let zoe = cloud.add_account("zoe", &AddAccountOptions::default()).unwrap();

    assert!(!SEEDED_PEOPLE.iter().any(|person| person.user_id == zoe.user_id));
    assert_eq!(
        (zoe.short.as_str(), zoe.name.as_str(), zoe.username.as_str()),
        ("zoe", "Zoe", "zoe")
    );
    assert_eq!(cloud.add_account("ZOE", &AddAccountOptions::default()).unwrap(), zoe);
    let renamed = AddAccountOptions {
        name: Some("Otra".to_owned()),
        ..AddAccountOptions::default()
    };
    assert_eq!(cloud.add_account("zoe", &renamed).unwrap(), zoe);
    let people = cloud.people().unwrap();
    assert_eq!(people.last(), Some(&zoe));
    assert_eq!(people.len(), 5);
    assert_eq!(cloud.resolve_account(Some("zoe")).unwrap(), zoe.user_id);
    let dialogs: Vec<_> = cloud
        .dialogs(Some(zoe.user_id))
        .unwrap()
        .into_iter()
        .map(|chat| (chat.id, chat.kind))
        .collect();
    assert_eq!(dialogs, vec![(zoe.user_id, TelegramChatKind::Saved)]);
    let (_, messages) = cloud.read_chat(zoe.user_id, Some(zoe.user_id)).unwrap();
    let texts: Vec<_> = messages.iter().map(|message| message.text.clone()).collect();
    assert_eq!(texts, vec![Some("Notas de Zoe".to_owned())]);
    assert_eq!(messages[0].from_id, Some(zoe.user_id));
    expect_code(
        cloud.add_account("no válido!", &AddAccountOptions::default()),
        "validation_failed",
    );

    let device = account_device(directory.path(), "zoe-desk", "");
    device.account.start_phone_login(&zoe.phone).await.unwrap();
    let status = device.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert!(status.authorized());
    let account = status.account.unwrap();
    assert_eq!((account.user_id, account.display_name.as_str()), (zoe.user_id, "Zoe"));

    let qr = account_device_with(directory.path(), "zoe-qr", "zoe", |options| {
        options.auto_approve_seconds = 0.0
    });
    let approved = qr.account.start_qr_login().await.unwrap();
    assert!(approved.authorized());
    assert_eq!(approved.account.unwrap().user_id, zoe.user_id);
}

#[test]
fn add_contact_is_one_way_and_idempotent() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = FakeTelegramCloud::new(directory.path());

    cloud.add_contact(DANI, ANA).unwrap();
    cloud.add_contact(DANI, ANA).unwrap();

    assert_eq!(cloud.person(DANI).unwrap().contacts, vec![ANA]);
    assert!(!cloud.person(ANA).unwrap().contacts.contains(&DANI));
    expect_code(cloud.add_contact(DANI, 777000777), "validation_failed");
    expect_code(cloud.add_contact(777000777, ANA), "validation_failed");
}

#[test]
fn profile_photo_is_a_jpeg_except_for_accounts_without_photo() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = FakeTelegramCloud::new(directory.path());

    let ana = cloud.profile_photo(Some(ANA)).unwrap().unwrap();
    let carlos = cloud.profile_photo(Some(CARLOS)).unwrap().unwrap();

    assert!(ana.starts_with(&[0xFF, 0xD8]));
    assert!(carlos.starts_with(&[0xFF, 0xD8]));
    assert_eq!(cloud.profile_photo(None).unwrap(), Some(ana));
    assert_eq!(cloud.profile_photo(Some(DANI)).unwrap(), None);
}

// 2. Sign-in picks the account ------------------------------------------------------------------------------------

#[tokio::test]
async fn qr_login_signs_in_to_the_configured_account() {
    let directory = tempfile::tempdir().unwrap();
    let carlos = account_device_with(directory.path(), "carlos-desk", "carlos", |options| {
        options.auto_approve_seconds = 0.0
    });

    let status = carlos.account.start_qr_login().await.unwrap();

    assert!(status.authorized());
    assert_eq!(status.account.unwrap().user_id, CARLOS);
    let later = carlos.account.status().await.unwrap().account.unwrap();
    assert_eq!(later.user_id, CARLOS);
    assert_eq!(later.display_name, "Carlos Ruiz");

    let dani = account_device_with(directory.path(), "dani-desk", "dani", |options| {
        options.manual_login = true
    });
    let pending = dani.account.start_qr_login().await.unwrap();
    assert_eq!(pending.step, LoginStep::QrPending);
    let approved = dani.account.approve_pending_login().await.unwrap();
    assert!(approved.authorized());
    assert_eq!(approved.account.unwrap().user_id, DANI);
}

#[tokio::test]
async fn phone_login_signs_in_to_the_account_with_that_number() {
    let directory = tempfile::tempdir().unwrap();
    let cases = [
        ("beto-desk", "", "+57 300 000 0003", BETO),
        ("beto-laptop", "carlos", "+573000000003", BETO),
        ("dani-desk", "dani", "+57 311 555 0000", DANI),
        ("ana-desk", "", "+57 311 555 0000", ANA),
    ];
    for (name, account, number, expected) in cases {
        let device = account_device(directory.path(), name, account);
        device.account.start_phone_login(number).await.unwrap();
        let status = device.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
        let signed_in = status.account.unwrap();
        assert_eq!(signed_in.user_id, expected, "{name}");
        if expected == ANA {
            assert_eq!(signed_in, *FAKE_USER);
        }
    }
}

#[tokio::test]
async fn cloud_approval_signs_each_instance_in_to_the_account_it_asked_for() {
    let directory = tempfile::tempdir().unwrap();
    let manual = |options: &mut bento_adapters::fake_telegram::FakeTelegramOptions| options.manual_login = true;
    let devices = [
        (ANA, account_device_with(directory.path(), "ana-desk", "", manual)),
        (
            CARLOS,
            account_device_with(directory.path(), "carlos-desk", "carlos", manual),
        ),
        (
            BETO,
            account_device_with(directory.path(), "beto-desk", &BETO.to_string(), manual),
        ),
    ];
    for (_, device) in &devices {
        assert_eq!(
            device.account.start_qr_login().await.unwrap().step,
            LoginStep::QrPending
        );
    }

    assert_eq!(
        FakeTelegramCloud::new(directory.path())
            .approve_pending_logins()
            .unwrap(),
        3
    );
    assert_eq!(
        FakeTelegramCloud::new(directory.path())
            .approve_pending_logins()
            .unwrap(),
        0
    );

    for (user_id, device) in &devices {
        let status = device.account.status().await.unwrap();
        assert!(status.authorized());
        assert_eq!(status.account.unwrap().user_id, *user_id);
    }
    let cloud = FakeTelegramCloud::new(directory.path());
    let models = |user_id: Option<i64>| -> HashSet<String> {
        cloud
            .authorizations(user_id)
            .unwrap()
            .into_iter()
            .map(|item| item.device_model)
            .collect()
    };
    assert!(models(Some(CARLOS)).contains("carlos-desk"));
    assert!(!models(None).contains("carlos-desk"));
}

#[tokio::test]
async fn accepting_a_login_token_signs_the_new_device_in_to_the_approvers_account() {
    let directory = tempfile::tempdir().unwrap();
    let host = account_device(directory.path(), "carlos-desk", "");
    sign_in_as(&host, CARLOS).await;
    let guest = account_device_with(directory.path(), "guest", "", |options| options.manual_login = true);
    let pending = guest.account.start_qr_login().await.unwrap();
    let token = pending.qr_token.unwrap();

    let accepted = host.account.accept_login_token(&token).await.unwrap();

    assert_eq!(accepted.device_model.as_deref(), Some("guest"));
    let status = guest.account.status().await.unwrap();
    assert!(status.authorized());
    assert_eq!(status.account.unwrap().user_id, CARLOS);
    let carlos_sessions: HashSet<String> = host
        .account
        .list_authorizations()
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    let expected: HashSet<String> = ["carlos-desk", "guest", "iPhone 15"].map(str::to_owned).into();
    assert_eq!(carlos_sessions, expected);
    assert!(
        !FakeTelegramCloud::new(directory.path())
            .authorizations(None)
            .unwrap()
            .iter()
            .any(|item| item.device_model == "guest")
    );
}

#[tokio::test]
async fn session_actor_and_avatar_follow_the_signed_in_account() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = Arc::new(FakeTelegramCloud::new(directory.path()));
    let session = Arc::new(FakeTelegramSession::new(
        cloud.clone() as Arc<dyn FakeCloud>,
        Arc::new(MemoryKeyStore::default()),
        test_options("carlos-desk", ""),
        None,
    ));
    let account = FakeTelegramAccount::new(Arc::clone(&session));
    assert_eq!(session.signed_in_user().await.unwrap(), None);
    assert_eq!(account.avatar_jpeg().await.unwrap(), None);
    expect_code(session.actor().await, "telegram_not_authorized");

    account.start_phone_login(phone(CARLOS)).await.unwrap();
    assert!(account.submit_code(FAKE_LOGIN_CODE).await.unwrap().authorized());

    assert_eq!(session.actor().await.unwrap(), CARLOS);
    assert_eq!(session.signed_in_user().await.unwrap(), Some(CARLOS));
    let avatar = account.avatar_jpeg().await.unwrap().unwrap();
    assert_eq!(Some(avatar.clone()), cloud.profile_photo(Some(CARLOS)).unwrap());
    assert_ne!(Some(avatar), cloud.profile_photo(Some(ANA)).unwrap());
    let own: HashSet<i64> = session
        .call_as(|cloud, actor| cloud.dialogs(Some(actor)))
        .await
        .unwrap()
        .into_iter()
        .map(|chat| chat.id)
        .collect();
    assert_eq!(own, HashSet::from([CARLOS, ANA, FAMILY_GROUP]));

    let dani = account_device(directory.path(), "dani-desk", "");
    sign_in_as(&dani, DANI).await;
    assert_eq!(dani.account.avatar_jpeg().await.unwrap(), None);
}

// 3. Authorizations per account -----------------------------------------------------------------------------------

#[tokio::test]
async fn each_account_lists_and_terminates_only_its_own_sessions() {
    let directory = tempfile::tempdir().unwrap();
    let ana = account_device(directory.path(), "ana-desk", "");
    let carlos = account_device(directory.path(), "carlos-desk", "");
    sign_in(&ana).await;
    sign_in_as(&carlos, CARLOS).await;
    let cloud = FakeTelegramCloud::new(directory.path());

    let models = |items: Vec<bento_domain::account::TelegramAuthorization>| -> HashSet<String> {
        items.into_iter().map(|item| item.device_model).collect()
    };
    assert_eq!(
        models(ana.account.list_authorizations().await.unwrap()),
        HashSet::from(["ana-desk".to_owned(), "Pixel 8".to_owned()])
    );
    assert_eq!(
        models(carlos.account.list_authorizations().await.unwrap()),
        HashSet::from(["carlos-desk".to_owned(), "iPhone 15".to_owned()])
    );
    for foreign in cloud.authorizations(Some(ANA)).unwrap() {
        expect_code(
            carlos.account.terminate_authorization(foreign.hash).await,
            "telegram_authorization_not_found",
        );
    }

    assert!(ana.account.status().await.unwrap().authorized());
    assert_eq!(cloud.authorizations(Some(ANA)).unwrap().len(), 2);
}

#[test]
fn cloud_authorizations_are_per_account_and_carry_the_user_id() {
    let directory = tempfile::tempdir().unwrap();
    let cloud = FakeTelegramCloud::new(directory.path());
    let carlos_desk = cloud
        .create_authorization(&test_options("carlos-desk", "carlos"), None)
        .unwrap();
    let mut ana_options = test_options("ana-desk", "");
    ana_options.app_name = "Bento".to_owned();
    let ana_desk = cloud.create_authorization(&ana_options, None).unwrap();
    let dani_desk = cloud
        .create_authorization(&test_options("dani-desk", ""), Some(DANI))
        .unwrap();

    assert_eq!(
        (carlos_desk.user_id, ana_desk.user_id, dani_desk.user_id),
        (CARLOS, ANA, DANI)
    );
    for user_id in [ANA, CARLOS, BETO, DANI] {
        let records = cloud.authorizations(Some(user_id)).unwrap();
        assert!(!records.is_empty());
        assert!(records.iter().all(|item| item.user_id == user_id));
    }
    let ids = |user_id: Option<i64>| -> HashSet<String> {
        cloud
            .authorizations(user_id)
            .unwrap()
            .into_iter()
            .map(|item| item.id)
            .collect()
    };
    assert_eq!(ids(None), ids(Some(ANA)));
    let carlos_models: HashSet<String> = cloud
        .authorizations(Some(CARLOS))
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    assert_eq!(
        carlos_models,
        HashSet::from(["carlos-desk".to_owned(), "iPhone 15".to_owned()])
    );
    let removed = cloud
        .remove_authorization(None, Some(carlos_desk.hash), Some(ANA))
        .unwrap();
    assert_eq!(removed, None);
    assert!(cloud.authorization(&carlos_desk.id).unwrap().is_some());
}

// 4. Per-account dialogs ------------------------------------------------------------------------------------------

#[tokio::test]
async fn each_account_has_its_own_dialogs() {
    let directory = tempfile::tempdir().unwrap();
    let ana = account_device(directory.path(), "ana-desk", "");
    let carlos = account_device(directory.path(), "carlos-desk", "");
    sign_in(&ana).await;
    sign_in_as(&carlos, CARLOS).await;

    let carlos_chats = carlos.chats.list_chats(None, 100).await.unwrap();
    let ana_chats = ana.chats.list_chats(None, 100).await.unwrap();

    let chat = |id: i64, title: &str, kind: TelegramChatKind| TelegramChat {
        id,
        title: title.to_owned(),
        kind,
    };
    assert_eq!(carlos_chats[0], chat(CARLOS, "Saved Messages", TelegramChatKind::Saved));
    assert!(carlos_chats.contains(&chat(ANA, "Ana Demo", TelegramChatKind::User)));
    assert!(carlos_chats.contains(&chat(FAMILY_GROUP, "Familia", TelegramChatKind::Group)));
    assert!(!titles(&carlos_chats).contains("Carlos Ruiz"));
    assert_eq!(ana_chats[0], chat(ANA, "Saved Messages", TelegramChatKind::Saved));
    assert_eq!(
        titles(&ana_chats),
        BTreeSet::from(["Saved Messages", "Carlos Ruiz", "Familia"].map(str::to_owned))
    );
    let cloud = FakeTelegramCloud::new(directory.path());
    let dani_kinds: Vec<_> = cloud
        .dialogs(Some(DANI))
        .unwrap()
        .into_iter()
        .map(|chat| chat.kind)
        .collect();
    assert_eq!(dani_kinds, vec![TelegramChatKind::Saved]);
    let beto_ids: HashSet<i64> = cloud
        .dialogs(Some(BETO))
        .unwrap()
        .into_iter()
        .map(|chat| chat.id)
        .collect();
    assert_eq!(beto_ids, HashSet::from([BETO, FAMILY_GROUP]));
}

#[tokio::test]
async fn each_account_sees_only_its_own_private_chats() {
    let directory = tempfile::tempdir().unwrap();
    let ana = account_device(directory.path(), "ana-desk", "");
    let carlos = account_device(directory.path(), "carlos-desk", "");
    sign_in(&ana).await;
    sign_in_as(&carlos, CARLOS).await;
    let cloud = FakeTelegramCloud::new(directory.path());

    let (_, carlos_saved) = cloud.read_chat(CARLOS, Some(CARLOS)).unwrap();
    let (_, ana_saved) = cloud.read_chat(ANA, None).unwrap();
    let texts: Vec<_> = carlos_saved.iter().map(|message| message.text.clone()).collect();
    assert_eq!(texts, vec![Some("Notas de Carlos Ruiz".to_owned())]);
    assert_eq!(ana_saved[0].text.as_deref(), Some("Lista de compras: pan, café, fruta"));
    let filenames = |items: Vec<bento_domain::telegram::TelegramMediaItem>| -> Vec<String> {
        items.into_iter().map(|item| item.filename).collect()
    };
    let ana_media: BTreeSet<String> = filenames(ana.chats.list_media(ANA, None, 100, "all").await.unwrap())
        .into_iter()
        .collect();
    assert_eq!(
        ana_media,
        BTreeSet::from(["atardecer.jpg".to_owned(), "recibo-cafe.pdf".to_owned()])
    );
    assert!(
        carlos
            .chats
            .list_media(CARLOS, None, 100, "all")
            .await
            .unwrap()
            .is_empty()
    );

    let (with_ana, messages) = cloud.read_chat(ANA, Some(CARLOS)).unwrap();
    assert_eq!(
        (with_ana.title.as_str(), with_ana.kind),
        ("Ana Demo", TelegramChatKind::User)
    );
    let texts: Vec<_> = messages.iter().map(|message| message.text.clone()).collect();
    assert_eq!(texts, vec![Some("¿Me pasas las fotos del paseo?".to_owned())]);
    assert_eq!(cloud.chat(CARLOS, None).unwrap().title, "Carlos Ruiz");
    assert_eq!(cloud.chat(CARLOS, Some(CARLOS)).unwrap().title, "Saved Messages");

    let source = write(&directory.path().join("nota.txt"), b"de Carlos");
    carlos
        .chats
        .send_file(
            ANA,
            &source,
            &OutgoingFile {
                filename: "nota.txt".into(),
                ..OutgoingFile::default()
            },
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        filenames(carlos.chats.list_media(ANA, None, 100, "all").await.unwrap()),
        vec!["nota.txt".to_owned()]
    );
    assert!(!filenames(ana.chats.list_media(ANA, None, 100, "all").await.unwrap()).contains(&"nota.txt".to_owned()));
}

#[tokio::test]
async fn vaults_belong_to_the_account_that_created_them() {
    let directory = tempfile::tempdir().unwrap();
    let ana = account_device(directory.path(), "ana-desk", "");
    let carlos = account_device(directory.path(), "carlos-desk", "");
    sign_in(&ana).await;
    sign_in_as(&carlos, CARLOS).await;
    let cloud = FakeTelegramCloud::new(directory.path());

    let layout = carlos.transport.create_vault("vlt_carlos", None).await.unwrap();

    assert_eq!(carlos.transport.find_vaults().await.unwrap(), vec![layout.clone()]);
    assert!(ana.transport.find_vaults().await.unwrap().is_empty());
    let channel_ids: BTreeSet<i64> = VaultChannelRole::ALL
        .iter()
        .map(|role| layout.channel_id(*role))
        .collect();
    for role in VaultChannelRole::ALL.iter() {
        let chat = cloud.chat(layout.channel_id(*role), Some(CARLOS)).unwrap();
        assert!(chat.creator && chat.role == Some(ChatRole::Creator) && chat.muted);
        assert_eq!(chat.archived, *role != VaultChannelRole::Inbox);
    }
    let carlos_folder: BTreeSet<i64> = cloud.folders(Some(CARLOS)).unwrap()["Bento"].iter().copied().collect();
    assert_eq!(carlos_folder, channel_ids);
    assert!(cloud.folders(None).unwrap().is_empty());
    expect_reason(cloud.chat(layout.files_channel_id, None), "CHANNEL_PRIVATE");

    cloud
        .invite_to_channel(layout.files_channel_id, &[ANA], Some(CARLOS))
        .unwrap();
    let as_ana = cloud.chat(layout.files_channel_id, None).unwrap();
    assert!(!as_ana.creator && as_ana.role == Some(ChatRole::Subscriber));
    assert!(!as_ana.muted && !as_ana.archived);
    assert!(ana.transport.find_vaults().await.unwrap().is_empty());
    assert!(cloud.folders(None).unwrap().is_empty());
}

#[tokio::test]
async fn list_chats_hides_shared_space_channels_owned_or_joined() {
    let directory = tempfile::tempdir().unwrap();
    let ana = account_device(directory.path(), "ana-desk", "");
    let carlos = account_device(directory.path(), "carlos-desk", "");
    sign_in(&ana).await;
    sign_in_as(&carlos, CARLOS).await;
    let cloud = FakeTelegramCloud::new(directory.path());
    let owned = cloud
        .create_channel(
            "Bento · Espacio",
            "bento:v1:space-files:spc_x\nCreado por Bento.",
            true,
            Some(ANA),
        )
        .unwrap();
    let joined = cloud
        .create_channel("Bento · Espacio sync", "bento:v1:space-sync:spc_x", true, Some(CARLOS))
        .unwrap();
    cloud.invite_to_channel(joined.id, &[ANA], Some(CARLOS)).unwrap();
    let news = cloud
        .create_channel("Noticias", "Canal de Carlos", true, Some(CARLOS))
        .unwrap();
    cloud.invite_to_channel(news.id, &[ANA], Some(CARLOS)).unwrap();

    let ana_chats = ana.chats.list_chats(None, 100).await.unwrap();
    let carlos_chats = carlos.chats.list_chats(None, 100).await.unwrap();

    let ana_dialogs: HashSet<i64> = cloud.dialogs(None).unwrap().into_iter().map(|chat| chat.id).collect();
    assert!(ana_dialogs.is_superset(&HashSet::from([owned.id, joined.id, news.id])));
    assert_eq!(
        titles(&ana_chats),
        BTreeSet::from(["Saved Messages", "Carlos Ruiz", "Familia", "Noticias"].map(str::to_owned))
    );
    assert!(carlos_chats.contains(&TelegramChat {
        id: news.id,
        title: "Noticias".to_owned(),
        kind: TelegramChatKind::Channel,
    }));
    assert!(!carlos_chats.iter().any(|chat| chat.id == joined.id));
    assert!(!carlos_chats.iter().any(|chat| chat.id == owned.id));
}

// 5. Two people in one channel through the adapters ---------------------------------------------------------------

#[tokio::test]
async fn an_admin_with_post_uploads_parts_to_another_accounts_channel() {
    let directory = tempfile::tempdir().unwrap();
    let ana = account_device(directory.path(), "ana-desk", "");
    let carlos = account_device(directory.path(), "carlos-desk", "");
    sign_in(&ana).await;
    sign_in_as(&carlos, CARLOS).await;
    let cloud = FakeTelegramCloud::new(directory.path());
    let channel = cloud
        .create_channel("Bento · Archivos compartidos", "Álbum familiar", true, None)
        .unwrap();
    let layout = VaultLayout {
        vault_id: "vlt_shared".to_owned(),
        files_channel_id: channel.id,
        sync_channel_id: channel.id,
        inbox_channel_id: channel.id,
    };
    let source = write(&directory.path().join("part.bin"), b"bytes de Carlos");

    expect_reason(
        carlos.parts.upload_part(&layout, &source, "p.bin").await,
        "CHANNEL_PRIVATE",
    );
    cloud.invite_to_channel(channel.id, &[CARLOS], None).unwrap();
    expect_reason(
        carlos.parts.upload_part(&layout, &source, "p.bin").await,
        "CHAT_WRITE_FORBIDDEN",
    );
    let promoted = cloud.edit_admin(channel.id, CARLOS, Some(&post()), None).unwrap();
    assert_eq!(promoted.role, ChatRole::Admin);
    assert_eq!(promoted.promoted_by, Some(ANA));

    let part = carlos.parts.upload_part(&layout, &source, "p.bin").await.unwrap();

    let message = cloud.message(channel.id, part.message_id, None).unwrap().unwrap();
    assert_eq!(message.from_id, Some(CARLOS));
    assert_eq!(part.channel_id, channel.id);
    assert_eq!(part.size_bytes, b"bytes de Carlos".len() as i64);
    let downloaded = ana
        .parts
        .download_part(&part, &directory.path().join("out").join("p.bin"))
        .await
        .unwrap();
    assert_eq!(std::fs::read(downloaded).unwrap(), b"bytes de Carlos");
    assert_eq!(ana.parts.read_part_range(&part, 9, 6).await.unwrap(), b"Carlos");
}

// 6. Legacy single-account clouds ---------------------------------------------------------------------------------

const LEGACY_CHANNEL: i64 = -1001000000001;
const LEGACY_FOLLOWED: i64 = -1001000000002;
const OLD_DATE: &str = "2026-08-01T10:00:00+00:00";

fn legacy_authorization(id: &str, hash: i64, device: (&str, &str, &str)) -> Value {
    json!({
        "id": id,
        "hash": hash,
        "device_model": device.0,
        "platform": device.1,
        "app_name": device.2,
        "created_at": "2025-07-28T10:00:00+00:00",
        "last_active_at": OLD_DATE,
    })
}

#[allow(clippy::too_many_arguments)]
fn legacy_chat(
    chat_id: i64,
    kind: &str,
    title: &str,
    creator: bool,
    muted: bool,
    archived: bool,
    messages: Vec<Value>,
    about: &str,
) -> Value {
    json!({
        "id": chat_id,
        "kind": kind,
        "title": title,
        "about": about,
        "creator": creator,
        "pinned_message_id": null,
        "muted": muted,
        "archived": archived,
        "next_message_id": messages.len() + 1,
        "messages": messages,
    })
}

/// A directory exactly as the single-account simulator wrote it (`cloud.json` version 1, chats without members).
fn write_legacy_cloud(root: &Path) {
    let cloud = json!({
        "version": 1,
        "user_id": ANA,
        "authorizations": [
            legacy_authorization("auth_phone", 5550000000000001, ("Pixel 8", "Android 15", "Telegram Android 11.4")),
            legacy_authorization("auth_x", 4242424242, ("old-desk", "linux", "Bento")),
        ],
        "login_tokens": {},
        "folders": {"Bento": [LEGACY_CHANNEL]},
        "next_channel_seq": 3,
    });
    let part = json!({"kind": "document", "filename": "parte.bin", "mime_type": "application/octet-stream",
                      "size_bytes": 5});
    let chats = [
        (
            LEGACY_CHANNEL,
            legacy_chat(
                LEGACY_CHANNEL,
                "channel",
                "Bento · Archivos",
                true,
                true,
                true,
                vec![
                    json!({"id": 1, "date": OLD_DATE, "text": "hola", "media": null, "reactions": ["👍"]}),
                    json!({"id": 2, "date": OLD_DATE, "text": null, "media": part, "reactions": []}),
                ],
                &channel_about(VaultChannelRole::Files, "vlt_legacy"),
            ),
        ),
        (
            LEGACY_FOLLOWED,
            legacy_chat(
                LEGACY_FOLLOWED,
                "channel",
                "Noticias",
                false,
                false,
                false,
                vec![json!({"id": 1, "date": OLD_DATE, "text": "bienvenidos", "media": null, "reactions": []})],
                "",
            ),
        ),
        (
            ANA,
            legacy_chat(
                ANA,
                "saved",
                "Saved Messages",
                true,
                false,
                false,
                vec![json!({"id": 1, "date": OLD_DATE, "text": "nota vieja", "media": null, "reactions": []})],
                "",
            ),
        ),
    ];
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join("cloud.json"), serde_json::to_vec(&cloud).unwrap()).unwrap();
    for (chat_id, payload) in chats {
        let directory = root.join("chats").join(chat_id.to_string());
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("chat.json"), serde_json::to_vec(&payload).unwrap()).unwrap();
    }
    let docs = root.join("chats").join(LEGACY_CHANNEL.to_string()).join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("2.bin"), b"parte").unwrap();
}

#[test]
fn legacy_cloud_is_upgraded_and_persisted() {
    let directory = tempfile::tempdir().unwrap();
    write_legacy_cloud(directory.path());
    let cloud = FakeTelegramCloud::new(directory.path());

    cloud.ensure_ready().unwrap();

    let persisted: Value =
        serde_json::from_slice(&std::fs::read(directory.path().join("cloud.json")).unwrap()).unwrap();
    assert_eq!(persisted["version"], json!(2));
    let accounts: BTreeSet<String> = persisted["accounts"].as_object().unwrap().keys().cloned().collect();
    let seeded: BTreeSet<String> = SEEDED_PEOPLE.iter().map(|person| person.user_id.to_string()).collect();
    assert_eq!(accounts, seeded);
    assert!(persisted.get("user_id").is_none() && persisted.get("folders").is_none());
    assert_eq!(cloud.people().unwrap(), *SEEDED_PEOPLE);
    let folders = cloud.folders(None).unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders["Bento"], vec![LEGACY_CHANNEL]);
    assert!(cloud.folders(Some(CARLOS)).unwrap().is_empty());
    let old_session = cloud.authorization("auth_x").unwrap().unwrap();
    assert_eq!(
        (old_session.user_id, old_session.device_model.as_str()),
        (ANA, "old-desk")
    );
    let ids: BTreeSet<String> = cloud
        .authorizations(None)
        .unwrap()
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(ids, BTreeSet::from(["auth_phone".to_owned(), "auth_x".to_owned()]));
    let carlos_models: Vec<String> = cloud
        .authorizations(Some(CARLOS))
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    assert_eq!(carlos_models, vec!["iPhone 15".to_owned()]);
    for person in SEEDED_PEOPLE.iter() {
        let saved: Vec<i64> = cloud
            .dialogs(Some(person.user_id))
            .unwrap()
            .into_iter()
            .filter(|chat| chat.kind == TelegramChatKind::Saved)
            .map(|chat| chat.id)
            .collect();
        assert_eq!(saved, vec![person.user_id]);
    }
    let (_, carlos_saved) = cloud.read_chat(CARLOS, Some(CARLOS)).unwrap();
    let texts: Vec<_> = carlos_saved.iter().map(|message| message.text.clone()).collect();
    assert_eq!(texts, vec![Some("Notas de Carlos Ruiz".to_owned())]);
    let (_, ana_saved) = cloud.read_chat(ANA, None).unwrap();
    let rows: Vec<_> = ana_saved
        .iter()
        .map(|message| (message.text.clone(), message.from_id))
        .collect();
    assert_eq!(rows, vec![(Some("nota vieja".to_owned()), Some(ANA))]);
}

#[test]
fn legacy_chats_are_read_as_the_default_accounts() {
    let directory = tempfile::tempdir().unwrap();
    write_legacy_cloud(directory.path());
    let cloud = FakeTelegramCloud::new(directory.path());

    let (chat, messages) = cloud.read_chat(LEGACY_CHANNEL, None).unwrap();

    assert_eq!(
        (chat.creator, chat.role, chat.muted, chat.archived),
        (true, Some(ChatRole::Creator), true, true)
    );
    assert!(chat.broadcast && chat.participants_count == 1 && chat.last_message_id == 2);
    assert_eq!(chat.admin_rights, Some(FakeAdminRights::full()));
    assert_eq!(messages[0].from_id, Some(ANA));
    assert_eq!(messages[0].text.as_deref(), Some("hola"));
    assert_eq!(messages[0].reactions, vec!["👍".to_owned()]);
    assert_eq!(messages[0].user_reactions, vec![(ANA, "👍".to_owned())]);
    assert_eq!(messages[1].media.as_ref().unwrap().filename, "parte.bin");
    let path = cloud.document_path(LEGACY_CHANNEL, 2, None).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"parte");

    let followed = cloud.chat(LEGACY_FOLLOWED, None).unwrap();
    assert!(!followed.creator && followed.role == Some(ChatRole::Subscriber) && followed.admin_rights.is_none());
    expect_reason(
        cloud.post_message(LEGACY_FOLLOWED, &text_message("hola"), None),
        "CHAT_WRITE_FORBIDDEN",
    );

    expect_reason(cloud.chat(LEGACY_CHANNEL, Some(CARLOS)), "CHANNEL_PRIVATE");
    let carlos_dialogs: HashSet<i64> = cloud
        .dialogs(Some(CARLOS))
        .unwrap()
        .into_iter()
        .map(|chat| chat.id)
        .collect();
    assert!(!carlos_dialogs.contains(&LEGACY_CHANNEL) && !carlos_dialogs.contains(&LEGACY_FOLLOWED));

    let posted = cloud
        .post_message(LEGACY_CHANNEL, &text_message("nuevo"), None)
        .unwrap();
    assert_eq!((posted.id, posted.from_id), (3, Some(ANA)));
    assert_eq!(cloud.create_channel("Otro", "", true, None).unwrap().id, -1001000000003);
}

fn text_message(value: &str) -> PostMessageOptions {
    PostMessageOptions {
        text: Some(value.to_owned()),
        ..PostMessageOptions::default()
    }
}

#[tokio::test]
async fn a_device_with_a_legacy_session_stays_signed_in_as_the_default_account() {
    let directory = tempfile::tempdir().unwrap();
    write_legacy_cloud(directory.path());
    let key_store = Arc::new(MemoryKeyStore::default());
    key_store
        .values
        .lock()
        .unwrap()
        .insert(TELEGRAM_SESSION.to_owned(), b"bento-fake-session:v1:auth_x".to_vec());
    let mut options = test_options("old-desk", "");
    options.app_name = "Bento".to_owned();
    let device = device_with(directory.path(), key_store, options, None);

    let status = device.account.status().await.unwrap();

    assert!(status.authorized());
    assert_eq!(status.account, Some(FAKE_USER.clone()));
    let sessions = device.account.list_authorizations().await.unwrap();
    assert!(sessions[0].current);
    assert_eq!(sessions[0].device_model, "old-desk");
    assert_eq!(
        titles(&device.chats.list_chats(None, 100).await.unwrap()),
        BTreeSet::from(["Saved Messages".to_owned(), "Noticias".to_owned()])
    );
}

// 7. Remote proxy -------------------------------------------------------------------------------------------------

/// The `remote` fixture: a `fake-telegram-serve` on loopback and a client with its own document cache. The client is
/// blocking and owns a runtime, so the test body runs on the plain test thread.
fn with_remote(test: impl FnOnce(&RemoteFakeTelegramCloud)) {
    let directory = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime
        .block_on(make_http_server(directory.path().join("served-cloud"), "127.0.0.1", 0))
        .unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    runtime.spawn(server.serve_forever());
    let remote =
        RemoteFakeTelegramCloud::with_options(&url, directory.path().join("client-cache"), system_clock(), 30.0)
            .unwrap();
    test(&remote);
    drop(remote);
    runtime.shutdown_background();
}

#[test]
fn remote_cloud_resolves_accounts() {
    with_remote(|remote| {
        assert_eq!(remote.resolve_account(Some("carlos")).unwrap(), CARLOS);
        assert_eq!(remote.resolve_account(Some("")).unwrap(), ANA);
        let carlos = remote.account(Some(CARLOS)).unwrap();
        assert_eq!((carlos.user_id, carlos.display_name.as_str()), (CARLOS, "Carlos Ruiz"));
        assert_eq!(carlos.username.as_deref(), Some("carlosruiz"));
        assert_eq!(carlos.phone_masked.as_deref(), Some("+57 ••• ••• 02"));
        assert_eq!(remote.people().unwrap(), *SEEDED_PEOPLE);
        assert_eq!(remote.profile_photo(Some(DANI)).unwrap(), None);
        expect_code(remote.resolve_account(Some("nadie")), "validation_failed");
    });
}

#[test]
fn remote_cloud_runs_the_invite_and_admin_flow_across_accounts() {
    with_remote(|remote| {
        let channel = remote
            .create_channel("Familia Bento", "Álbum", true, Some(CARLOS))
            .unwrap();
        assert!(channel.creator && channel.role == Some(ChatRole::Creator));
        let now = DateTime::<Utc>::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
        let expires = now + Duration::days(1);

        let invite = remote
            .export_chat_invite(
                channel.id,
                &ExportInviteOptions {
                    request_needed: true,
                    expire_date: Some(expires),
                    ..ExportInviteOptions::default()
                },
                Some(CARLOS),
            )
            .unwrap();

        assert!(invite.request_needed);
        assert_eq!(invite.expire_date, Some(expires));
        assert_eq!(invite.admin_id, CARLOS);
        let check = remote.check_chat_invite(&invite.hash, Some(ANA)).unwrap();
        assert_eq!(
            check,
            FakeInviteCheck {
                already_member: false,
                title: "Familia Bento".to_owned(),
                about: "Álbum".to_owned(),
                broadcast: true,
                request_needed: true,
                participants_count: 1,
                chat_id: None,
            }
        );
        expect_reason(
            remote.import_chat_invite(&invite.hash, Some(ANA)),
            "INVITE_REQUEST_SENT",
        );

        let requests = remote.join_requests(channel.id, None, Some(CARLOS)).unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            (
                requests[0].user_id,
                requests[0].requested,
                requests[0].invite_hash.as_deref()
            ),
            (ANA, true, Some(invite.hash.as_str()))
        );
        assert!(requests[0].contact);
        remote.hide_join_request(channel.id, ANA, true, Some(CARLOS)).unwrap();
        assert!(remote.join_requests(channel.id, None, Some(CARLOS)).unwrap().is_empty());
        let joined = remote.check_chat_invite(&invite.hash, Some(ANA)).unwrap();
        assert!(joined.already_member);
        assert_eq!(joined.chat_id, Some(channel.id));

        let promoted = remote.edit_admin(channel.id, ANA, Some(&post()), Some(CARLOS)).unwrap();

        assert_eq!(promoted.role, ChatRole::Admin);
        assert_eq!(promoted.admin_rights, Some(post()));
        assert_eq!(promoted.promoted_by, Some(CARLOS));
        let rows: HashSet<(i64, ChatRole)> = remote
            .participants(channel.id, Some(CARLOS))
            .unwrap()
            .into_iter()
            .map(|row| (row.user_id, row.role))
            .collect();
        assert_eq!(
            rows,
            HashSet::from([(CARLOS, ChatRole::Creator), (ANA, ChatRole::Admin)])
        );
        let seen = remote
            .dialogs(Some(ANA))
            .unwrap()
            .into_iter()
            .find(|chat| chat.id == channel.id)
            .unwrap();
        assert_eq!(seen.role, Some(ChatRole::Admin));
        assert_eq!(seen.admin_rights, Some(post()));
        assert!(
            !remote
                .dialogs(Some(DANI))
                .unwrap()
                .iter()
                .any(|chat| chat.id == channel.id)
        );
    });
}

#[test]
fn remote_documents_are_downloaded_as_the_acting_account() {
    with_remote(|remote| {
        let channel = remote
            .create_channel("Bento · Compartido", "", true, Some(CARLOS))
            .unwrap();
        remote.invite_to_channel(channel.id, &[ANA], Some(CARLOS)).unwrap();
        remote.edit_admin(channel.id, ANA, Some(&post()), Some(CARLOS)).unwrap();
        let options = PostMessageOptions {
            document: Some(DocumentUpload::from_bytes(b"foto de ana".to_vec(), "foto.jpg")),
            ..PostMessageOptions::default()
        };
        let message = remote.post_message(channel.id, &options, Some(ANA)).unwrap();
        assert_eq!(message.from_id, Some(ANA));

        let as_carlos = remote.document_path(channel.id, message.id, Some(CARLOS)).unwrap();
        let as_ana = remote.document_path(channel.id, message.id, Some(ANA)).unwrap();

        assert_eq!(std::fs::read(&as_carlos).unwrap(), b"foto de ana");
        assert_eq!(std::fs::read(&as_ana).unwrap(), b"foto de ana");
        assert_ne!(as_carlos, as_ana);
        expect_reason(
            remote.document_path(channel.id, message.id, Some(DANI)),
            "CHANNEL_PRIVATE",
        );
        let (_, carlos_saved) = remote.read_chat(CARLOS, Some(CARLOS)).unwrap();
        let texts: Vec<_> = carlos_saved.iter().map(|item| item.text.clone()).collect();
        assert_eq!(texts, vec![Some("Notas de Carlos Ruiz".to_owned())]);
    });
}

fn round_trip<T: Wire + PartialEq + Debug>(value: T) {
    let wire = serde_json::to_string(&value.encode()).unwrap();
    let decoded = T::decode(&serde_json::from_str::<Value>(&wire).unwrap()).unwrap();
    assert_eq!(decoded, value);
}

#[test]
fn codec_round_trips_the_people_and_membership_values() {
    let date = Utc.with_ymd_and_hms(2026, 9, 1, 10, 0, 0).unwrap();
    round_trip(FakeAdminRights {
        post: true,
        invite: true,
        ..FakeAdminRights::default()
    });
    round_trip(FakeAdminRights::full());
    round_trip(FakeInvite {
        hash: "abc".to_owned(),
        chat_id: -1001000000005,
        admin_id: CARLOS,
        date,
        title: None,
        request_needed: true,
        expire_date: Some(date + Duration::days(1)),
        usage_limit: Some(3),
        usage: 1,
        requested: 2,
        revoked: false,
    });
    round_trip(FakeInviteCheck {
        already_member: false,
        title: "Familia".to_owned(),
        about: String::new(),
        broadcast: true,
        request_needed: true,
        participants_count: 0,
        chat_id: None,
    });
    round_trip(FakeInviteCheck {
        already_member: true,
        title: "Familia".to_owned(),
        about: String::new(),
        broadcast: false,
        request_needed: false,
        participants_count: 0,
        chat_id: Some(-1001000000005),
    });
    round_trip(FakeInviteImporter {
        user_id: ANA,
        date,
        requested: true,
        invite_hash: Some("abc".to_owned()),
        approved_by: None,
        contact: true,
        about: None,
    });
    round_trip(FakeParticipant {
        user_id: ANA,
        role: ChatRole::Admin,
        date,
        admin_rights: Some(post()),
        inviter_id: None,
        promoted_by: None,
        contact: false,
    });
    round_trip(SEEDED_PEOPLE[1].clone());
    assert!(!SEEDED_PEOPLE[1].contacts.is_empty());
    round_trip(FakePerson {
        user_id: 777000101,
        short: "zoe".to_owned(),
        name: "Zoe".to_owned(),
        username: "zoe".to_owned(),
        phone: "+573017000101".to_owned(),
        contacts: Vec::new(),
        photo: false,
    });
    round_trip(ChatRole::Admin);
    round_trip(ChatRole::Subscriber);
}
