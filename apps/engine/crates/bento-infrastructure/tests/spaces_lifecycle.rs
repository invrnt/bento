//! Stage 35a: the journeys of a shared space on whole devices (S1, S2, S3, S6, S7, S8), composed as in production over
//! one fake Telegram cloud (architecture `shared-spaces.md` § Invitations, § Leaving, removal, deletion).

mod spaces_lifecycle_support;
mod spaces_support;
mod sync_support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bento_adapters::db::engine::DbError;
use bento_application::spaces::keys::{SPACE_OWNER_CANNOT_LEAVE, SPACE_OWNER_REQUIRED};
use bento_domain::errors::{DomainError, VAULT_NOT_READY};
use bento_domain::space_invites::{
    InviteLink, InviteOutcome, InviteResult, InviteState, JoinBlock, JoinSecret, JoinState, SPACE_ALREADY_MEMBER,
    SPACE_CONFIRM_MISMATCH, SPACE_FORMER_MEMBER, SPACE_INVITE_EXPIRED, SPACE_INVITE_REVOKED, SPACE_INVITES_LIMIT,
    SPACE_LIMIT_REACHED, SPACE_UPLOADS_PENDING,
};
use bento_domain::space_membership::{
    MemberKeys, invite_store_name, join_store_name, key_store_id, keyring_from_json, keyring_store_name,
    member_store_name,
};
use bento_domain::spaces::{
    INVITE_LIFETIME_DAYS, MAX_OPEN_INVITES, MAX_SHARED_SPACES, PERSONAL_SPACE_ID, SpaceRole, SpaceState,
};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{DEVICE_REMOVED, LOOP, SKIPPED_OPS, SPACE_FORGET_PENDING};
use bento_ports::spaces::{CHANNEL_NOT_LISTED, SpaceRegistryPort};
use serde_json::{Value, json};
use spaces_lifecycle_support::*;
use spaces_support::{ANA, BETO, CARLOS};
use tokio::sync::Semaphore;
use tokio::time::timeout;

/// The code of the error `result` must be.
fn code<T>(result: Result<T, DomainError>) -> String {
    match result {
        Ok(_) => panic!("this should have been refused"),
        Err(error) => error.code,
    }
}

fn stored(device: &Device, name: &str) -> Vec<u8> {
    device
        .key_store
        .get_sync(name)
        .unwrap()
        .unwrap_or_else(|| panic!("{} holds {name}", device.name))
}

/// Key store names of `device` under `prefix`.
fn secrets_under(device: &Device, prefix: &str) -> Vec<String> {
    let names = device.key_store.names();
    names.into_iter().filter(|name| name.starts_with(prefix)).collect()
}

/// Ops of others `device` did not accept in the space.
async fn refused_ops(device: &Device, space_id: &str) -> i64 {
    let count = device.state_value(space_id, SKIPPED_OPS).await;
    count.map_or(0, |count| count.parse().unwrap())
}

/// The catalog as it is on disk, with what is still in its log.
fn catalog_bytes(dir: &Path) -> Vec<u8> {
    let mut bytes = std::fs::read(dir.join("bento.sqlite3")).unwrap();
    bytes.extend(std::fs::read(dir.join("bento.sqlite3-wal")).unwrap_or_default());
    bytes
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// A key as it could have been written down: raw, base64url or hexadecimal.
fn spellings(label: &str, key: &[u8]) -> Vec<(String, Vec<u8>)> {
    vec![
        (format!("{label}, raw"), key.to_vec()),
        (format!("{label}, base64url"), b64url_encode(key).into_bytes()),
        (format!("{label}, hex"), hex::encode(key).into_bytes()),
    ]
}

fn member_key_spellings(keys: &MemberKeys) -> Vec<(String, Vec<u8>)> {
    let mut found = spellings("the signing key", &keys.sign_priv);
    found.extend(spellings("the box key", &keys.box_priv));
    found
}

fn link_spellings(link: &InviteLink) -> Vec<(String, Vec<u8>)> {
    let mut found = spellings("the link secret", &link.secret);
    found.push(("the Sync channel's link".into(), link.sync_hash.clone().into_bytes()));
    found.push(("the Files channel's link".into(), link.files_hash.clone().into_bytes()));
    found
}

/// Never says which bytes were found, only what they are.
fn assert_not_on_disk(device: &Device, secrets: &[(String, Vec<u8>)]) {
    let bytes = catalog_bytes(&device.dir);
    for (label, needle) in secrets {
        assert!(!needle.is_empty(), "{label}");
        assert!(!contains(&bytes, needle), "{}: {label} is in the catalog", device.name);
    }
}

// S1 ---------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s1_a_guest_joins_and_what_they_add_is_attributed() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let beto = world.person("beto", BETO).await;

    let space = create_space(&ana).await;
    let before = ana.overview(&space).await;
    assert_eq!(before.info.name.as_deref(), Some("Familia"));
    assert_eq!((before.info.role, before.members), (SpaceRole::Owner, 1));
    ana.add_asset(&space, "asset_ana").await;

    let view = ask_to_join(&ana, &carlos, &space).await;
    let waiting = carlos.spaces().joins().await.unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].state, JoinState::WaitingApproval);
    assert!(!carlos.is_mounted(&space).await, "nobody approved yet");
    let invites = ana.spaces().invites(&space).await.unwrap();
    let requests: Vec<i64> = invites[0].requests.iter().map(|request| request.user_id).collect();
    assert_eq!(requests, [CARLOS]);

    approve(&ana, &carlos, &space, &view.invite.id).await;
    settle(&[&ana, &carlos]).await;
    for device in [&ana, &carlos] {
        assert!(device.is_mounted(&space).await, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
    }
    let joined = carlos.overview(&space).await;
    assert_eq!(joined.info.role, SpaceRole::Member);
    assert_eq!(joined.info.name.as_deref(), Some("Familia"));
    assert_eq!(joined.owner_user_id, Some(ANA));
    assert_eq!(
        carlos.spaces().join_status(&waiting[0].id).await.unwrap().state,
        JoinState::Completed
    );
    // What was there before Carlos.
    assert!(carlos.has_asset("asset_ana"));
    assert_eq!(carlos.added_by("asset_ana"), Some(ANA));

    carlos.add_asset(&space, "asset_carlos").await;
    settle(&[&carlos, &ana]).await;
    assert!(ana.has_asset("asset_carlos"));
    assert_eq!(ana.added_by("asset_carlos"), Some(CARLOS));

    // Both screens show the same emojis.
    let on_ana = ana.spaces().safety_emojis(&space, CARLOS).await.unwrap();
    assert!(!on_ana.is_empty());
    assert_eq!(on_ana, carlos.spaces().safety_emojis(&space, ANA).await.unwrap());

    // The invitation was for one person, and nothing of it stays behind.
    assert!(ana.spaces().invites(&space).await.unwrap().is_empty());
    assert!(secrets_under(&ana, "space.invite.").is_empty());
    assert!(secrets_under(&carlos, "space.join.").is_empty());
    let link = view.web_link.unwrap();
    assert_eq!(code(beto.spaces().join(&link).await), SPACE_INVITE_REVOKED);
    assert_eq!(code(carlos.spaces().join(&link).await), SPACE_ALREADY_MEMBER);
}

#[tokio::test]
async fn s1_links_and_keys_never_reach_the_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;

    let view = ana.spaces().create_invite(&space).await.unwrap();
    let web_link = view.web_link.clone().unwrap();
    let link = InviteLink::parse(&web_link).unwrap();
    assert!(web_link.starts_with(SITE));
    assert!(
        contains(&catalog_bytes(&ana.dir), view.invite.id.as_bytes()),
        "the invitation's row is where this test looks"
    );
    // The part every form of the link has.
    let (_, parameters) = web_link.split_once('#').unwrap();
    let mut secrets = vec![("the invitation link".to_string(), parameters.as_bytes().to_vec())];
    secrets.extend(link_spellings(&link));
    let member: Value = serde_json::from_slice(&stored(&ana, &member_store_name(&space))).unwrap();
    secrets.extend(member_key_spellings(&MemberKeys::from_json(&member).unwrap()));
    let keyring: Value = serde_json::from_slice(&stored(&ana, &keyring_store_name(&space))).unwrap();
    for key in keyring_from_json(&keyring).unwrap().keys.values() {
        secrets.extend(spellings("the space key", key));
    }
    assert_not_on_disk(&ana, &secrets);
    // Nor after this person's other devices were told.
    ana.cycle().await;
    assert_not_on_disk(&ana, &secrets);

    let join = carlos.spaces().join(&web_link).await.unwrap();
    let pending = JoinSecret::from_bytes(&stored(&carlos, &join_store_name(&join.id))).unwrap();
    let mut guest_secrets = secrets.clone();
    guest_secrets.extend(member_key_spellings(&pending.member));
    assert_not_on_disk(&carlos, &guest_secrets);

    ana.reconcile().await;
    approve(&ana, &carlos, &space, &view.invite.id).await;
    settle(&[&ana, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    // The other device takes the secrets in with personal sync.
    let tablet = world.second_device("carlos-tablet", &carlos).await;
    settle(&[&tablet]).await;
    assert!(tablet.is_mounted(&space).await);
    for device in [&ana, &carlos, &tablet] {
        assert_not_on_disk(device, &guest_secrets);
    }
}

// S2, S3 -----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s2_the_other_devices_of_each_person_get_the_space_by_themselves() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    ana.add_asset(&space, "asset_ana").await;
    carlos.add_asset(&space, "asset_carlos").await;
    settle(&[&ana, &carlos]).await;

    let laptop = world.second_device("ana-laptop", &ana).await;
    let tablet = world.second_device("carlos-tablet", &carlos).await;
    for (device, role) in [(&laptop, SpaceRole::Owner), (&tablet, SpaceRole::Member)] {
        assert!(
            device.is_mounted(&space).await,
            "{}: personal sync is enough",
            device.name
        );
        settle(&[device]).await;
        assert_eq!(device.overview(&space).await.info.role, role, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
        assert_eq!(device.added_by("asset_ana"), Some(ANA), "{}", device.name);
        assert_eq!(device.added_by("asset_carlos"), Some(CARLOS), "{}", device.name);
    }

    // They write as the same person.
    laptop.add_asset(&space, "asset_laptop").await;
    tablet.add_asset(&space, "asset_tablet").await;
    settle(&[&laptop, &tablet, &ana, &carlos]).await;
    for device in [&ana, &carlos] {
        assert_eq!(device.added_by("asset_laptop"), Some(ANA), "{}", device.name);
        assert_eq!(device.added_by("asset_tablet"), Some(CARLOS), "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
    }
}

#[tokio::test]
async fn s3_a_new_device_brings_the_space_back_when_the_first_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let beto = world.person("beto", BETO).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    ana.add_asset(&space, "asset_first_epoch").await;
    settle(&[&ana, &carlos]).await;
    // A second key, so the space comes back with its whole keyring.
    ana.spaces().repair_access(&space).await.unwrap();
    settle(&[&ana, &carlos]).await;
    assert!(!ana.overview(&space).await.repairing);
    carlos.add_asset(&space, "asset_second_epoch").await;
    settle(&[&ana, &carlos]).await;
    assert_eq!((ana.epoch(&space).await, carlos.epoch(&space).await), (2, 2));

    let names = [member_store_name(&space), keyring_store_name(&space)];
    let keys: Vec<Vec<u8>> = names.iter().map(|name| stored(&ana, name)).collect();
    let recovered = world.second_device("ana-recovered", &ana).await;
    drop(ana);
    settle(&[&recovered]).await;

    assert_eq!(recovered.mounted().await, [space.clone()]);
    for (name, key) in names.iter().zip(&keys) {
        assert!(stored(&recovered, name) == *key, "{name} came back as it was");
    }
    assert_eq!(recovered.members(&space).await, [ANA, CARLOS]);
    assert_eq!(recovered.added_by("asset_first_epoch"), Some(ANA));
    assert_eq!(recovered.added_by("asset_second_epoch"), Some(CARLOS));

    // It organizes the space like the lost one.
    admit(&recovered, &beto, &space).await;
    settle(&[&carlos, &beto]).await;
    assert_eq!(carlos.members(&space).await, [ANA, CARLOS, BETO]);
    assert!(beto.has_asset("asset_first_epoch") && beto.has_asset("asset_second_epoch"));
}

// S6 ---------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s6_a_member_can_trash_but_not_purge_what_someone_else_added() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    ana.add_asset(&space, "asset_ana").await;
    carlos.add_asset(&space, "asset_carlos").await;
    carlos.add_asset(&space, "asset_spare").await;
    settle(&[&ana, &carlos]).await;
    assert!(ana.has_asset("asset_carlos") && ana.has_asset("asset_spare") && carlos.has_asset("asset_ana"));

    carlos.set_trashed("asset_ana", true);
    settle(&[&carlos, &ana]).await;
    assert!(ana.is_trashed("asset_ana"));
    ana.set_trashed("asset_ana", false);
    settle(&[&ana, &carlos]).await;
    for device in [&ana, &carlos] {
        assert!(
            device.has_asset("asset_ana") && !device.is_trashed("asset_ana"),
            "{}",
            device.name
        );
    }

    // A device that deletes it anyway only deletes its own copy.
    let before = refused_ops(&ana, &space).await;
    carlos.purge_asset("asset_ana");
    settle(&[&carlos, &ana]).await;
    assert!(ana.has_asset("asset_ana") && !ana.is_trashed("asset_ana"));
    assert!(refused_ops(&ana, &space).await > before);

    // Whoever added it, and the organizer, can.
    carlos.purge_asset("asset_carlos");
    ana.purge_asset("asset_spare");
    settle(&[&carlos, &ana]).await;
    for device in [&ana, &carlos] {
        assert!(!device.has_asset("asset_carlos"), "{}", device.name);
        assert!(!device.has_asset("asset_spare"), "{}", device.name);
    }
}

// S7 ---------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s7_leaving_keeps_the_uploads_there_and_nothing_here() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    ana.add_asset(&space, "asset_ana").await;
    carlos.add_asset(&space, "asset_carlos").await;
    settle(&[&ana, &carlos]).await;
    let tablet = world.second_device("carlos-tablet", &carlos).await;
    settle(&[&tablet]).await;
    assert!(tablet.has_asset("asset_carlos"));
    assert_eq!(ana.epoch(&space).await, 1);
    assert_eq!(code(ana.spaces().leave(&space, false).await), SPACE_OWNER_CANNOT_LEAVE);

    carlos.spaces().leave(&space, false).await.unwrap();
    settle(&[&carlos, &tablet]).await;
    for device in [&carlos, &tablet] {
        assert!(!device.is_mounted(&space).await, "{}", device.name);
        assert_eq!(device.leftovers(&space), Vec::<String>::new(), "{}", device.name);
        assert!(
            !device.has_asset("asset_ana") && !device.has_asset("asset_carlos"),
            "{}",
            device.name
        );
    }
    assert_eq!(carlos.overview(&space).await.info.state, SpaceState::Left);
    assert!(world.channels_of(CARLOS, &space).is_empty());

    // Ana's device does the rest on its own: new keys that Carlos never had.
    settle(&[&ana]).await;
    assert_eq!(ana.epoch(&space).await, 2);
    assert_eq!(ana.members(&space).await, [ANA]);
    assert!(ana.overview(&space).await.pending_removals.is_empty());
    let former = ana.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    assert!(former.left_at.is_some());
    assert_eq!(ana.added_by("asset_carlos"), Some(CARLOS));
    assert!(ana.has_asset("asset_ana"));

    // The same account does not come back, not even after dismissing the notice.
    let link = ana.spaces().create_invite(&space).await.unwrap().web_link.unwrap();
    carlos.spaces().dismiss(&space).await.unwrap();
    assert!(carlos.spaces().overview().await.unwrap().is_empty());
    let preview = carlos.spaces().preview_join(&link).await.unwrap();
    assert_eq!(
        (preview.can_join, preview.reason),
        (false, Some(JoinBlock::FormerMember))
    );
    assert_eq!(code(carlos.spaces().join(&link).await), SPACE_FORMER_MEMBER);
}

// S8 ---------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s8_deleting_a_space_leaves_nothing_anywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let beto = world.person("beto", BETO).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    admit(&ana, &beto, &space).await;
    carlos.add_asset(&space, "asset_carlos").await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&carlos, &ana, &laptop, &beto]).await;
    for device in [&ana, &laptop, &beto] {
        assert!(device.has_asset("asset_carlos"), "{}", device.name);
    }
    assert_eq!(world.channels_of(ANA, &space).len(), 2);
    // An invitation nobody used goes with the space.
    ana.spaces().create_invite(&space).await.unwrap();
    settle(&[&ana, &laptop]).await;
    assert_eq!(secrets_under(&laptop, "space.invite.").len(), 1);

    assert_eq!(
        code(carlos.spaces().delete(&space, "Familia").await),
        SPACE_OWNER_REQUIRED
    );
    assert_eq!(
        code(ana.spaces().delete(&space, "Familias").await),
        SPACE_CONFIRM_MISMATCH
    );
    assert_eq!(code(ana.spaces().dismiss(&space).await), "validation_failed");
    ana.spaces().delete(&space, "Familia").await.unwrap();
    // Carlos reads that it was deleted before the channels go. Beto is offline and never does.
    ana.sync_space(&space).await.unwrap();
    carlos.cycle().await;
    settle(&[&ana, &laptop, &carlos]).await;
    assert_eq!(beto.mounted().await, [space.clone()]);
    for _ in 0..4 {
        // Channels that stay closed for ten minutes.
        world.clock.advance(300.0);
        beto.cycle().await;
    }

    let ended = [
        (&ana, SpaceState::Closed),
        (&laptop, SpaceState::Closed),
        (&carlos, SpaceState::Closed),
        (&beto, SpaceState::Removed),
    ];
    for (device, state) in ended {
        let name = &device.name;
        assert_eq!(device.overview(&space).await.info.state, state, "{name}");
        assert!(world.channels_of(device.user_id, &space).is_empty(), "{name}");
        assert_eq!(device.leftovers(&space), Vec::<String>::new(), "{name}");
        assert_eq!(secrets_under(device, "space."), Vec::<String>::new(), "{name}");
        assert!(!device.has_asset("asset_carlos"), "{name}");
        // The notice goes when its person has read it, and does not come back.
        device.spaces().dismiss(&space).await.unwrap();
        device.cycle().await;
        assert!(device.spaces().overview().await.unwrap().is_empty(), "{name}");
    }
}

// Invitations ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_invitation_made_on_one_device_is_finished_by_another() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana]).await;

    let view = ana.spaces().create_invite(&space).await.unwrap();
    ana.cycle().await;
    let link = view.web_link.clone().unwrap();
    carlos.spaces().join(&link).await.unwrap();

    // From here on the device that made it is off.
    laptop.cycle().await;
    let invites = laptop.spaces().invites(&space).await.unwrap();
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].invite.id, view.invite.id);
    assert!(invites[0].web_link == view.web_link, "both devices show the same link");
    assert_eq!(invites[0].requests.len(), 1);
    assert_eq!(invites[0].requests[0].user_id, CARLOS);
    approve(&laptop, &carlos, &space, &view.invite.id).await;
    settle(&[&laptop, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(laptop.members(&space).await, [ANA, CARLOS]);

    // It comes back to a finished invitation.
    settle(&[&ana, &laptop, &carlos]).await;
    assert_eq!(ana.members(&space).await, [ANA, CARLOS]);
    for device in [&ana, &laptop] {
        assert!(
            device.spaces().invites(&space).await.unwrap().is_empty(),
            "{}",
            device.name
        );
        assert!(secrets_under(device, "space.invite.").is_empty(), "{}", device.name);
        assert_eq!(device.epoch(&space).await, 1, "{}", device.name);
    }
}

#[tokio::test]
async fn a_cancelled_invitation_lets_nobody_in_and_does_not_burn_the_guest() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;

    let view = ask_to_join(&ana, &carlos, &space).await;
    let invite_id = view.invite.id.as_str();
    let revoked = ana.spaces().revoke_invite(&space, invite_id).await.unwrap();
    assert_eq!(revoked.invite.state, InviteState::Revoked);
    assert!(revoked.web_link.is_none() && revoked.deep_link.is_none());
    assert!(!ana.key_store.names().contains(&invite_store_name(invite_id)));
    assert!(ana.spaces().invites(&space).await.unwrap().is_empty());
    let late = ana
        .spaces()
        .approve_request(&space, invite_id, &without_keys(CARLOS))
        .await;
    assert_eq!(code(late), SPACE_INVITE_REVOKED);

    settle(&[&ana, &carlos]).await;
    let joins = carlos.spaces().joins().await.unwrap();
    assert_eq!(joins.len(), 1);
    assert_eq!(joins[0].state, JoinState::Rejected);
    assert_eq!(joins[0].error_code.as_deref(), Some(SPACE_INVITE_REVOKED));
    assert!(secrets_under(&carlos, "space.").is_empty());
    assert!(world.channels_of(CARLOS, &space).is_empty());
    let link = view.web_link.as_ref().unwrap();
    assert_eq!(code(carlos.spaces().join(link).await), SPACE_INVITE_REVOKED);

    admit(&ana, &carlos, &space).await;
}

#[tokio::test]
async fn an_invitation_expires_after_its_days() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let beto = world.person("beto", BETO).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    let link = view.web_link.as_ref().unwrap();
    assert!(beto.spaces().preview_join(link).await.unwrap().can_join);

    world.clock.advance((INVITE_LIFETIME_DAYS * 24 * 3600) as f64);
    let late = ana
        .spaces()
        .approve_request(&space, &view.invite.id, &without_keys(CARLOS))
        .await;
    assert_eq!(code(late), SPACE_INVITE_EXPIRED);
    let preview = beto.spaces().preview_join(link).await.unwrap();
    assert_eq!((preview.can_join, preview.reason), (false, Some(JoinBlock::Expired)));
    assert_eq!(code(beto.spaces().join(link).await), SPACE_INVITE_EXPIRED);

    settle(&[&ana, &carlos]).await;
    assert!(ana.spaces().invites(&space).await.unwrap().is_empty());
    assert!(secrets_under(&ana, "space.invite.").is_empty());
    let joins = carlos.spaces().joins().await.unwrap();
    assert_eq!(joins.len(), 1);
    assert_eq!(joins[0].state, JoinState::Expired);
    assert_eq!(joins[0].error_code.as_deref(), Some(SPACE_INVITE_EXPIRED));
    assert!(secrets_under(&carlos, "space.").is_empty());
    assert!(!carlos.is_mounted(&space).await);
}

#[tokio::test]
async fn spaces_and_invitations_have_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;

    let mut created = Vec::new();
    for index in 0..MAX_SHARED_SPACES {
        let info = ana
            .spaces()
            .create(&format!("Espacio {index}"), "indigo", None)
            .await
            .unwrap();
        created.push(info.space_id);
    }
    settle(&[&ana]).await;
    assert_eq!(
        code(ana.spaces().create("Uno más", "amber", None).await),
        SPACE_LIMIT_REACHED
    );

    let space = create_space(&carlos).await;
    let link = carlos.spaces().create_invite(&space).await.unwrap().web_link.unwrap();
    let own = carlos.spaces().preview_join(&link).await.unwrap();
    assert_eq!((own.can_join, own.reason), (false, Some(JoinBlock::OwnSpace)));
    assert_eq!(code(carlos.spaces().join(&link).await), SPACE_ALREADY_MEMBER);
    let full = ana.spaces().preview_join(&link).await.unwrap();
    assert_eq!((full.can_join, full.reason), (false, Some(JoinBlock::Limit)));
    assert_eq!(code(ana.spaces().join(&link).await), SPACE_LIMIT_REACHED);

    // A space that ended gives its place back, and a join under way takes it.
    ana.spaces().delete(&created[0], "Espacio 0").await.unwrap();
    settle(&[&ana]).await;
    assert!(ana.spaces().preview_join(&link).await.unwrap().can_join);
    let join = ana.spaces().join(&link).await.unwrap();
    assert_eq!(join.state, JoinState::WaitingApproval);
    assert_eq!(
        code(ana.spaces().create("Uno más", "amber", None).await),
        SPACE_LIMIT_REACHED
    );

    for _ in 1..MAX_OPEN_INVITES {
        carlos.spaces().create_invite(&space).await.unwrap();
    }
    assert_eq!(code(carlos.spaces().create_invite(&space).await), SPACE_INVITES_LIMIT);
    let open = carlos.spaces().invites(&space).await.unwrap();
    assert_eq!(open.len() as i64, MAX_OPEN_INVITES);
    carlos.spaces().revoke_invite(&space, &open[0].invite.id).await.unwrap();
    carlos.spaces().create_invite(&space).await.unwrap();
}

#[tokio::test]
async fn a_join_cannot_be_cancelled_once_its_device_introduced_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    approve(&ana, &carlos, &space, &view.invite.id).await;
    carlos.cycle().await;
    let join = carlos.spaces().joins().await.unwrap().remove(0);
    assert_eq!(join.state, JoinState::Joining);

    // Ana may be registering him right now.
    assert_eq!(code(carlos.spaces().cancel_join(&join.id).await), SPACE_ALREADY_MEMBER);
    settle(&[&ana, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(ana.members(&space).await, [ANA, CARLOS]);

    // Before that he can.
    let beto = world.person("beto", BETO).await;
    let view = ask_to_join(&ana, &beto, &space).await;
    let join = beto.spaces().joins().await.unwrap().remove(0);
    let cancelled = beto.spaces().cancel_join(&join.id).await.unwrap();
    assert_eq!(cancelled.state, JoinState::Cancelled);
    ana.spaces().revoke_invite(&space, &view.invite.id).await.unwrap();
}

/// Two devices of Ana, and Carlos and Beto asking to join with the same link.
async fn two_guests_and_two_devices(world: &World) -> (Device, Device, Device, Device, String, String) {
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let beto = world.person("beto", BETO).await;
    let space = create_space(&ana).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana]).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    beto.spaces().join(view.web_link.as_ref().unwrap()).await.unwrap();
    ana.cycle().await;
    laptop.cycle().await;
    (ana, laptop, carlos, beto, space, view.invite.id)
}

#[tokio::test]
async fn two_devices_that_admit_different_people_end_with_one_of_them() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, laptop, carlos, beto, space, invite_id) = two_guests_and_two_devices(&world).await;
    for (device, guest) in [(&ana, CARLOS), (&laptop, BETO)] {
        device
            .spaces()
            .approve_request(&space, &invite_id, &without_keys(guest))
            .await
            .unwrap();
    }

    let everyone = [&ana, &laptop, &carlos, &beto];
    settle(&everyone).await;
    for _ in 0..4 {
        world.clock.advance(300.0);
        for device in everyone {
            device.cycle().await;
        }
    }
    let members = ana.members(&space).await;
    assert_eq!(members.len(), 2, "the invitation was for one person: {members:?}");
    assert_eq!(laptop.members(&space).await, members);
    for guest in [&carlos, &beto] {
        let name = &guest.name;
        let admitted = members.contains(&guest.user_id);
        assert_eq!(guest.is_mounted(&space).await, admitted, "{name}");
        let channels = if admitted { 2 } else { 0 };
        assert_eq!(world.channels_of(guest.user_id, &space).len(), channels, "{name}");
        assert!(secrets_under(guest, "space.join.").is_empty(), "{name}");
    }
    for device in [&ana, &laptop] {
        assert!(device.spaces().invites(&space).await.unwrap().is_empty());
        assert!(device.overview(&space).await.pending_removals.is_empty());
        // The one who approved the other person is told who got in.
        let outcome = outcome(device, &space, &invite_id).await;
        assert_eq!(
            (outcome.result, outcome.user_id),
            (InviteResult::Granted, Some(members[1]))
        );
    }
}

#[tokio::test]
async fn cancelling_on_one_device_while_another_registers_the_guest_leaves_no_dead_member() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana]).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    approve(&ana, &carlos, &space, &view.invite.id).await;
    ana.cycle().await;
    laptop.cycle().await;
    carlos.cycle().await;

    // The laptop writes him down, and before Ana's other device hears of it she cancels there.
    laptop.sync_space(&space).await.unwrap();
    laptop.reconcile().await;
    assert!(laptop.members(&space).await.contains(&CARLOS));
    ana.spaces().revoke_invite(&space, &view.invite.id).await.unwrap();
    assert_eq!(
        world.channels_of(CARLOS, &space).len(),
        2,
        "nobody is put out before this device read the whole channel"
    );
    ana.cycle().await;
    assert!(world.channels_of(CARLOS, &space).is_empty());

    for _ in 0..3 {
        settle(&[&ana, &laptop]).await;
    }
    for device in [&ana, &laptop] {
        assert_eq!(device.members(&space).await, [ANA], "{}", device.name);
        assert!(
            device.overview(&space).await.pending_removals.is_empty(),
            "{}",
            device.name
        );
    }
}

async fn outcome(device: &Device, space: &str, invite_id: &str) -> InviteOutcome {
    let view = device.spaces().invite(space, invite_id).await.unwrap();
    view.outcome.expect("the invitation ended")
}

#[tokio::test]
async fn the_end_of_an_invitation_is_told_for_a_month() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana]).await;

    let used = ask_to_join(&ana, &carlos, &space).await.invite.id;
    approve(&ana, &carlos, &space, &used).await;
    let approved = ana.spaces().invite(&space, &used).await.unwrap();
    assert_eq!((approved.invite.state, approved.outcome), (InviteState::Approved, None));
    settle(&[&ana, &carlos]).await;
    let granted = outcome(&ana, &space, &used).await;
    assert_eq!((granted.result, granted.user_id), (InviteResult::Granted, Some(CARLOS)));
    assert!(!granted.readmission && granted.finished_at.is_some());

    let cancelled = ana.spaces().create_invite(&space).await.unwrap().invite.id;
    settle(&[&ana, &laptop]).await;
    let view = ana.spaces().revoke_invite(&space, &cancelled).await.unwrap();
    let end = view.outcome.unwrap();
    assert_eq!((end.result, end.user_id), (InviteResult::Cancelled, None));

    // Her other device knows as much as the state of each says.
    settle(&[&ana, &laptop]).await;
    let theirs = outcome(&laptop, &space, &used).await;
    assert_eq!((theirs.result, theirs.user_id), (InviteResult::Granted, Some(CARLOS)));
    assert_eq!(outcome(&laptop, &space, &cancelled).await.result, InviteResult::Ended);

    assert!(ana.spaces().invites(&space).await.unwrap().is_empty());
    let recent = ana.spaces().recent_invites(&space).await.unwrap();
    let ids: Vec<&str> = recent.iter().map(|view| view.invite.id.as_str()).collect();
    assert_eq!(ids, [cancelled.as_str(), used.as_str()]);
    assert!(
        recent
            .iter()
            .all(|view| view.web_link.is_none() && view.deep_link.is_none())
    );
    world.clock.advance(31.0 * 86_400.0);
    assert!(ana.spaces().recent_invites(&space).await.unwrap().is_empty());
    assert_eq!(
        code(ana.spaces().invite(&space, "inv_none").await),
        "space_request_not_found"
    );
    assert_eq!(code(carlos.spaces().invite(&space, &used).await), SPACE_OWNER_REQUIRED);
}

/// They were let into the channels, and their Bento never opened in time to say hello.
#[tokio::test]
async fn someone_who_was_late_to_open_bento_can_be_invited_again_from_any_device() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana]).await;
    let late = ask_to_join(&ana, &carlos, &space).await.invite.id;
    approve(&ana, &carlos, &space, &late).await;
    settle(&[&ana, &laptop]).await;
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);

    // Both devices of Ana find that the time is up, one after the other.
    world.clock.advance(8.0 * 86_400.0);
    settle(&[&ana, &laptop]).await;
    assert!(world.channels_of(CARLOS, &space).is_empty());
    let expired = outcome(&ana, &space, &late).await;
    assert_eq!((expired.result, expired.user_id), (InviteResult::Expired, Some(CARLOS)));

    settle(&[&carlos]).await;
    admit(&laptop, &carlos, &space).await;
    // Neither device takes them out for what the first invitation left.
    for _ in 0..2 {
        settle(&[&ana, &laptop, &carlos]).await;
        world.clock.advance(8.0 * 86_400.0);
    }
    for device in [&ana, &laptop, &carlos] {
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
        assert!(
            device.overview(&space).await.pending_removals.is_empty(),
            "{}",
            device.name
        );
    }
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);
}

/// The laptop still has the approval when the phone cancels it: it does not let them back in, not even when they ask
/// again with another link that nobody approved.
#[tokio::test]
async fn a_device_that_did_not_hear_of_a_cancellation_lets_nobody_back_in() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana]).await;
    let cancelled = ask_to_join(&ana, &carlos, &space).await.invite.id;
    approve(&ana, &carlos, &space, &cancelled).await;
    settle(&[&ana, &laptop]).await;
    let known = laptop.spaces().invite(&space, &cancelled).await.unwrap().invite;
    assert_eq!(
        (known.state, known.approved_user_id),
        (InviteState::Approved, Some(CARLOS))
    );
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);

    ana.spaces().revoke_invite(&space, &cancelled).await.unwrap();
    settle(&[&ana]).await;
    assert!(world.channels_of(CARLOS, &space).is_empty());
    for _ in 0..3 {
        laptop.reconcile().await;
        assert!(world.channels_of(CARLOS, &space).is_empty());
        carlos.cycle().await;
    }

    let waiting = ask_to_join(&ana, &carlos, &space).await.invite.id;
    laptop.reconcile().await;
    assert!(world.channels_of(CARLOS, &space).is_empty());
    let known = laptop.spaces().invite(&space, &cancelled).await.unwrap().invite;
    assert_eq!(known.state, InviteState::Approved, "the laptop has not heard yet");

    settle(&[&laptop, &ana, &carlos]).await;
    assert!(world.channels_of(CARLOS, &space).is_empty());
    assert!(!carlos.is_mounted(&space).await);
    for device in [&ana, &laptop] {
        assert_eq!(device.members(&space).await, [ANA], "{}", device.name);
        assert_ne!(outcome(device, &space, &cancelled).await.result, InviteResult::Granted);
    }

    // The request is still there, and approving it is what lets them in.
    approve(&ana, &carlos, &space, &waiting).await;
    settle(&[&ana, &laptop, &carlos]).await;
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);
    assert_eq!(laptop.members(&space).await, [ANA, CARLOS]);
}

/// Once they introduced themselves, another device may be giving them the keys: they stay out for good.
#[tokio::test]
async fn someone_who_introduced_themselves_is_shut_out_for_good() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    approve(&ana, &carlos, &space, &view.invite.id).await;
    carlos.cycle().await;
    ana.spaces().revoke_invite(&space, &view.invite.id).await.unwrap();
    settle(&[&ana]).await;
    assert!(world.channels_of(CARLOS, &space).is_empty());
    assert_eq!(ana.members(&space).await, [ANA]);

    world.clock.advance(86_400.0);
    for channel_id in world.channels_of(ANA, &space) {
        let refused = world
            .cloud
            .invite_to_channel(channel_id, &[CARLOS], Some(ANA))
            .unwrap_err();
        assert_eq!(refused.details["reason"], "USER_KICKED");
    }
}

// Losing access ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_channel_missing_from_the_chat_list_never_ends_a_space() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    for device in [&ana, &carlos] {
        device.faults.unlisted.store(true, Ordering::SeqCst);
        let failing = json!({"state": "idle", "error": {"code": "storage_unavailable"}}).to_string();
        device.state(&space).set_value(LOOP, &failing).await.unwrap();
        for _ in 0..5 {
            world.clock.advance(300.0);
            let report = device.reconcile().await;
            assert!(
                report.failures.iter().any(|(_, code)| code == CHANNEL_NOT_LISTED),
                "{}: it says why it does not know",
                device.name
            );
        }
        assert!(device.is_mounted(&space).await, "{}", device.name);
        device.faults.unlisted.store(false, Ordering::SeqCst);
    }
    settle(&[&ana, &carlos]).await;
    for device in [&ana, &carlos] {
        assert_eq!(device.overview(&space).await.sync_error, None, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
    }
}

#[tokio::test]
async fn a_failing_sync_asks_about_both_channels() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let space = create_space(&ana).await;
    ana.reconcile().await;
    let failing = json!({"state": "idle", "error": {"code": "storage_unavailable"}}).to_string();
    ana.state(&space).set_value(LOOP, &failing).await.unwrap();
    ana.faults.roles_asked.lock().clear();
    ana.reconcile().await;
    let layout = ana.context(&space).await.layout;
    let asked = ana.faults.roles_asked.lock().clone();
    assert_eq!(asked, [layout.files_channel_id, layout.sync_channel_id]);
}

#[tokio::test]
async fn a_join_ends_only_after_telegram_refused_it_for_ten_minutes() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    approve(&ana, &carlos, &space, &view.invite.id).await;
    let state = async || carlos.spaces().joins().await.unwrap()[0].state;
    carlos.cycle().await;
    assert_eq!(state().await, JoinState::Joining);

    carlos.faults.unlisted.store(true, Ordering::SeqCst);
    for _ in 0..5 {
        world.clock.advance(300.0);
        carlos.cycle().await;
    }
    assert_eq!(state().await, JoinState::Joining, "not finding a channel is no refusal");
    carlos.faults.unlisted.store(false, Ordering::SeqCst);

    for channel_id in world.channels_of(CARLOS, &space) {
        ana.runtime.spaces.remove_member(channel_id, CARLOS).await.unwrap();
    }
    for _ in 0..2 {
        carlos.cycle().await;
        assert_eq!(state().await, JoinState::Joining, "one refusal is not enough");
        world.clock.advance(300.0);
    }
    carlos.cycle().await;
    assert_eq!(state().await, JoinState::Rejected);
    assert!(secrets_under(&carlos, "space.").is_empty());
}

// Leaving with work to send ----------------------------------------------------------------------------------------

/// An item of `space` whose original never left `device`.
fn add_unsent_original(device: &Device, space: &str) {
    let at = "2026-01-01 10:00:00.000000";
    device
        .db
        .with_conn(|conn| {
            conn.execute_batch(&format!(
                "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                 processing_state, created_at, updated_at, space_id) VALUES ('asset_here_only', 'image', 'photos', \
                 'a.jpg', 'a.jpg', 'image/jpeg', 3, 'sha', 'indexed', '{at}', '{at}', '{space}'); \
                 INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, created_at, space_id) \
                 VALUES ('blob_here_only', 'asset_here_only', 'local', 'original', 'a', 3, '{at}', '{space}');"
            ))
            .map_err(DbError::from)
        })
        .unwrap();
}

#[tokio::test]
async fn leaving_says_what_would_be_lost_and_goes_on_only_when_told() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    settle(&[&ana, &carlos]).await;
    carlos.add_asset(&space, "asset_unsent").await;
    add_unsent_original(&carlos, &space);

    let error = carlos.spaces().leave(&space, false).await.unwrap_err();
    assert_eq!(error.code, SPACE_UPLOADS_PENDING);
    let count = |key: &str| error.details[key].as_i64().unwrap();
    assert_eq!(count("uploads"), 1);
    assert!(count("changes") > 0);
    assert_eq!(count("pending"), count("uploads") + count("changes"));
    settle(&[&carlos, &ana]).await;
    assert!(carlos.is_mounted(&space).await, "nothing was started");
    assert!(ana.has_asset("asset_unsent"));

    carlos.spaces().leave(&space, true).await.unwrap();
    settle(&[&carlos, &ana]).await;
    assert_eq!(carlos.overview(&space).await.info.state, SpaceState::Left);
    assert_eq!(carlos.leftovers(&space), Vec::<String>::new());
    assert_eq!(ana.members(&space).await, [ANA]);
}

#[tokio::test]
async fn what_is_added_while_leaving_is_not_lost_either() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    settle(&[&ana, &carlos]).await;

    carlos.spaces().leave(&space, false).await.unwrap();
    let me = carlos.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    assert!(
        me.left_at.is_some() && carlos.is_mounted(&space).await,
        "on his way out"
    );
    add_unsent_original(&carlos, &space);
    settle(&[&carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);
    let error = carlos.spaces().leave(&space, false).await.unwrap_err();
    assert_eq!(error.code, SPACE_UPLOADS_PENDING);
    assert_eq!(error.details["uploads"], 1);

    carlos.spaces().leave(&space, true).await.unwrap();
    settle(&[&carlos]).await;
    assert_eq!(carlos.overview(&space).await.info.state, SpaceState::Left);
    assert_eq!(carlos.leftovers(&space), Vec::<String>::new());
}

// A device put out of the vault ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_removed_device_forgets_every_key_it_can_and_comes_back_for_the_rest() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    create_space(&carlos).await;
    ask_to_join(&ana, &carlos, &space).await;
    assert_eq!(secrets_under(&carlos, "space.join.").len(), 1);
    let rename = |from: &str, to: &str| {
        let sql = format!("ALTER TABLE {from} RENAME TO {to}");
        carlos
            .db
            .with_conn(|conn| conn.execute_batch(&sql).map_err(DbError::from))
            .unwrap();
    };

    // Nothing can say which joins there are.
    rename("space_joins", "space_joins_away");
    let personal = carlos.state(PERSONAL_SPACE_ID);
    personal.set_value(DEVICE_REMOVED, "1").await.unwrap();
    assert!(carlos.spaces().forget_all().await.is_err());
    let left = secrets_under(&carlos, "space.");
    assert!(
        left.iter().all(|name| name.starts_with("space.join.")),
        "the rest went: {left:?}"
    );
    assert!(personal.get_value(SPACE_FORGET_PENDING).await.unwrap().is_some());

    rename("space_joins_away", "space_joins");
    carlos.reconcile().await;
    assert!(secrets_under(&carlos, "space.").is_empty());
    assert_eq!(personal.get_value(SPACE_FORGET_PENDING).await.unwrap(), None);

    // The keys of the vault go a moment later. Whatever waited until now makes no new key.
    let link = ana.spaces().create_invite(&space).await.unwrap().web_link.unwrap();
    assert_eq!(
        code(carlos.spaces().create("Otra", "amber", None).await),
        VAULT_NOT_READY
    );
    assert_eq!(code(carlos.spaces().join(&link).await), VAULT_NOT_READY);
    assert!(!carlos.reconcile().await.pending);
    assert!(secrets_under(&carlos, "space.").is_empty());
}

#[tokio::test]
async fn an_approved_guest_who_takes_their_time_is_looked_for_less_and_less() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let mut ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    let lists = |ana: &Device| ana.faults.participant_lists.load(Ordering::SeqCst);
    let before = lists(&ana);
    approve(&ana, &carlos, &space, &view.invite.id).await;
    assert_eq!(lists(&ana), before + 2, "both channels, at once");
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);

    // Carlos closed Bento. The worker looks at the space every minute, and starts again in between.
    let approved = lists(&ana);
    for minute in 0..60 {
        world.clock.advance(60.0);
        assert!(ana.reconcile().await.pending, "minute {minute}");
        if minute % 10 == 0 {
            ana.restart();
        }
    }
    let hour = lists(&ana) - approved;
    assert!((2..=4).contains(&hour), "two channels every half hour: {hour}");

    // Ana asks for it: once.
    let asked = lists(&ana);
    ana.spaces().sync_now(&space).await.unwrap();
    for _ in 0..3 {
        ana.reconcile().await;
    }
    assert_eq!(lists(&ana), asked + 2);

    // His device is back: nothing waits for the next look.
    settle(&[&carlos, &ana]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(ana.members(&space).await, [ANA, CARLOS]);
}

#[tokio::test]
async fn asking_now_while_telegram_refuses_asks_once() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    ana.faults.refuse_lists.store(true, Ordering::SeqCst);
    approve(&ana, &carlos, &space, &view.invite.id).await;
    let lists = || ana.faults.participant_lists.load(Ordering::SeqCst);
    for _ in 0..10 {
        ana.reconcile().await;
    }
    let spaced_out = lists();
    ana.reconcile().await;
    assert_eq!(lists(), spaced_out, "it waits after the first looks");

    ana.spaces().sync_now(&space).await.unwrap();
    for _ in 0..5 {
        ana.reconcile().await;
    }
    assert_eq!(lists(), spaced_out + 1);
}

// Several spaces at once --------------------------------------------------------------------------------------------

/// More than anything here takes when nothing holds it.
const LONG: Duration = Duration::from_secs(30);
const SHORT: Duration = Duration::from_millis(200);

#[tokio::test]
async fn a_space_telegram_does_not_answer_for_delays_only_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let slow = create_space(&ana).await;
    let other = ana.spaces().create("Trabajo", "amber", None).await.unwrap().space_id;
    settle(&[&ana]).await;
    let view = ask_to_join(&ana, &carlos, &slow).await;
    approve(&ana, &carlos, &slow, &view.invite.id).await;

    // Carlos has not introduced himself. Once it is time to look for him again, the next pass asks for the participants
    // of both channels, and gets no answer about the second.
    world.clock.advance(31.0 * 60.0);
    let answer = Arc::new(Semaphore::new(0));
    let channel = ana.context(&slow).await.layout.files_channel_id;
    *ana.faults.unanswered.lock() = Some((channel, answer.clone()));
    let lists = || ana.faults.participant_lists.load(Ordering::SeqCst);
    let before = lists();
    let hasty = ana.spaces().clone().with_patience(SHORT);
    let report = timeout(LONG, hasty.reconcile()).await.expect("the pass ends").unwrap();
    assert!(report.pending);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    let waits = async {
        while lists() < before + 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(LONG, waits).await.expect("it asks");

    // Later passes leave that space alone, and go on with the others.
    let asked = lists();
    assert!(timeout(LONG, hasty.reconcile()).await.expect("ends").unwrap().pending);
    assert_eq!(lists(), asked);

    // What Ana asks for in another space, or about any of them, waits for nobody.
    let elsewhere = async {
        ana.spaces().update(&other, Some("Oficina"), None).await.unwrap();
        ana.spaces().create_invite(&other).await.unwrap();
        ana.spaces().create("Viajes", "indigo", None).await.unwrap();
        ana.spaces().set_notify(&slow, false).await.unwrap();
        ana.spaces().device_removed("dev_other").await.unwrap();
        ana.spaces().overview().await.unwrap().len()
    };
    assert_eq!(timeout(LONG, elsewhere).await.expect("nothing waits"), 3);

    // In the space itself it waits for the answer, and so does forgetting every key.
    let cancel = || ana.spaces().revoke_invite(&slow, &view.invite.id);
    assert!(timeout(SHORT, cancel()).await.is_err());
    assert!(timeout(SHORT, ana.spaces().forget_all()).await.is_err());
    let pending = ana.state(PERSONAL_SPACE_ID).get_value(SPACE_FORGET_PENDING).await;
    assert!(pending.unwrap().is_some(), "written down before it waits");
    assert!(!secrets_under(&ana, "space.").is_empty());

    *ana.faults.unanswered.lock() = None;
    answer.add_permits(1);
    let revoked = timeout(LONG, cancel()).await.expect("the space is free").unwrap();
    assert_eq!(revoked.invite.state, InviteState::Revoked);
    timeout(LONG, ana.spaces().forget_all()).await.expect("alone").unwrap();
    assert!(secrets_under(&ana, "space.").is_empty());
}

#[tokio::test]
async fn the_last_place_for_a_space_is_given_once() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    for index in 1..MAX_SHARED_SPACES {
        let name = format!("Espacio {index}");
        ana.spaces().create(&name, "indigo", None).await.unwrap();
    }
    let space = create_space(&carlos).await;
    let link = carlos.spaces().create_invite(&space).await.unwrap().web_link.unwrap();

    let (first, second, join) = tokio::join!(
        ana.spaces().create("Una", "amber", None),
        ana.spaces().create("Otra", "green", None),
        ana.spaces().join(&link),
    );
    let refusals: Vec<String> = [first.err(), second.err(), join.err()]
        .into_iter()
        .flatten()
        .map(|error| error.code)
        .collect();
    assert_eq!(refusals, [SPACE_LIMIT_REACHED, SPACE_LIMIT_REACHED]);
}

#[tokio::test]
async fn asking_twice_at_once_for_one_creation_makes_one_space() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let id = Some("2f0c1c9e-7a0e-4c53-9d0b-6a5d1c1f0a11");
    let (first, second, _) = tokio::join!(
        ana.spaces().create("Familia", "green", id),
        ana.spaces().create("Familia", "green", id),
        ana.reconcile(),
    );
    assert_eq!(first.unwrap().space_id, second.unwrap().space_id);
    assert_eq!(ana.spaces().overview().await.unwrap().len(), 1);
}

// Shared spaces turned off and on ----------------------------------------------------------------------------------

#[tokio::test]
async fn a_device_that_had_spaces_off_finds_them_once_they_are_on() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let mut laptop = world.second_device("ana-laptop", &ana).await;
    let space = create_space(&ana).await;
    let ended = ana.spaces().create("Viaje", "amber", None).await.unwrap().space_id;
    settle(&[&ana]).await;
    ana.spaces().create_invite(&space).await.unwrap();
    ana.spaces().delete(&ended, "Viaje").await.unwrap();
    settle(&[&ana]).await;

    laptop.sync_personal_without_spaces().await;
    assert!(laptop.mounted().await.is_empty());
    assert!(laptop.spaces().overview().await.unwrap().is_empty());

    // Turned on after an update: nothing new has to be posted for it.
    laptop.restart();
    laptop.sync_personal().await;
    assert_eq!(laptop.mounted().await, [space.clone()]);
    settle(&[&ana, &laptop]).await;
    let info = laptop.overview(&space).await.info;
    assert_eq!((info.name.as_deref(), info.role), (Some("Familia"), SpaceRole::Owner));
    assert_eq!(laptop.spaces().invites(&space).await.unwrap().len(), 1);
    assert!(!laptop.is_mounted(&ended).await);
    assert!(secrets_under(&laptop, &format!("space.{}", key_store_id(&ended))).is_empty());
}
