//! Stage 35a: what the lifecycle service does with the keys of a space (journeys S4, S5, S10 and S11, requirements
//! S35-R1, R3 and R7), on whole devices over the fake Telegram cloud (architecture `shared-spaces.md`).

mod spaces_lifecycle_support;
mod spaces_support;
mod sync_support;

use std::collections::BTreeMap;

use bento_adapters::db::engine::DbError;
use bento_application::spaces::keyring_bytes;
use bento_application::spaces::lifecycle::invites::RequestApproval;
use bento_application::sync::shared::SPACE_KEYS_MISSING_CODE;
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{
    SIG_FIELD, document_signing_message, invite_grant_aad, key_commitment, keys_grant_aad, rekey_proof_message,
};
use bento_domain::space_invites::{
    GrantSecrets, InviteLink, InviteResult, InviteState, JoinSecret, JoinState, RepairForecast, RequestState,
    SPACE_INVITE_STALE, SPACE_READMISSION_UNCONFIRMED, SPACE_REQUEST_CHANGED, SPACE_REQUEST_NOT_FOUND,
    SpaceGrantDocument, SpaceHello, TAG_FIELD,
};
use bento_domain::space_membership::{MemberKeys, OwnerKeys, join_store_name};
use bento_domain::space_rules::{KeysGrant, Rekey, SpaceHeader, SpaceKeysMessage};
use bento_domain::spaces::{SpacePerson, SpaceState};
use bento_domain::sync::{SyncBatch, SyncEntity, SyncMessageKind, SyncOpKind};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{LAST_SKIPPED, SPACE_KEYS_MISSING, SPACE_OWNER_RETIRED};
use bento_domain::vault::canonical_json;
use bento_ports::repositories::ClockPort;
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{SpaceInviteRepositoryPort, SpaceRegistryPort};
use serde_json::{Map, Value, json};

use spaces_lifecycle_support::{
    Device, Fault, World, admit, approve, as_shown, ask_to_join, create_space, settle, without_keys,
};
use spaces_support::{ANA, BETO, CARLOS, asset_fields, display_name, hlc, raw_op, space_crypto};

const DAY: f64 = 86_400.0;

struct Family {
    ana: Device,
    carlos: Device,
    beto: Device,
    space: String,
}

/// Ana's space with Carlos and Beto in it, everyone up to date.
async fn family(world: &World) -> Family {
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let beto = world.person("beto", BETO).await;
    let space = create_space(&ana).await;
    admit(&ana, &carlos, &space).await;
    admit(&ana, &beto, &space).await;
    settle(&[&ana, &carlos, &beto]).await;
    for device in [&ana, &carlos, &beto] {
        assert_eq!(device.members(&space).await, [ANA, CARLOS, BETO], "{}", device.name);
        assert_eq!(device.epoch(&space).await, 1, "{}", device.name);
    }
    Family {
        ana,
        carlos,
        beto,
        space,
    }
}

async fn member_keys(device: &Device, space: &str) -> MemberKeys {
    device.context(space).await.member.unwrap().keys()
}

/// The documents of `kind` in the space's Sync channel, oldest first.
async fn documents(reader: &Device, space: &str, kind: SyncMessageKind) -> Vec<(i64, Vec<u8>)> {
    let layout = reader.context(space).await.layout;
    let transport = &reader.runtime.transport;
    let mut found = Vec::new();
    for message in transport.list_sync_messages(&layout, 0, 1000).await.unwrap() {
        if message.kind == kind {
            let bytes = transport
                .download_sync_document(&layout, message.message_id, None)
                .await
                .unwrap();
            found.push((message.message_id, bytes));
        }
    }
    found
}

async fn keys_messages(reader: &Device, space: &str) -> Vec<SpaceKeysMessage> {
    let documents = documents(reader, space, SyncMessageKind::Keys).await;
    documents
        .iter()
        .map(|(_, bytes)| SpaceKeysMessage::parse(bytes).unwrap())
        .collect()
}

/// The epoch of the owner's snapshot the pinned header points to.
async fn snapshot_epoch(reader: &Device, space: &str) -> Option<i64> {
    let layout = reader.context(space).await.layout;
    let text = reader.runtime.transport.read_header_text(&layout).await.unwrap()?;
    SpaceHeader::parse(&text).unwrap().snapshot.map(|pointer| pointer.epoch)
}

/// A batch that adds `asset_id`, sealed under `keyring` and signed as `(user_id, keys)`, posted by `poster`.
async fn post_batch(
    poster: &Device,
    space: &str,
    keyring: &VaultKeyring,
    (user_id, keys): (i64, &MemberKeys),
    asset_id: &str,
) -> i64 {
    let device_id = poster.device_id();
    let op = raw_op(
        SyncEntity::Asset,
        asset_id,
        SyncOpKind::Upsert,
        asset_fields("forged.jpg", poster.clock.now()),
        &hlc(&poster.clock, &device_id),
        &device_id,
    );
    let batch = SyncBatch {
        batch_id: uuid::Uuid::new_v4().to_string(),
        device_id,
        ops: vec![op],
    };
    let payload = Value::Object(batch.to_dict());
    let envelope = space_crypto()
        .seal_signed_json(
            keyring,
            SealPurpose::Sync,
            &payload,
            space.as_bytes(),
            space,
            user_id,
            keys,
        )
        .unwrap();
    let layout = poster.context(space).await.layout;
    poster
        .runtime
        .transport
        .post_sync_document(&layout, SyncMessageKind::Batch, &envelope)
        .await
        .unwrap()
        .message_id
}

async fn assert_skipped(device: &Device, space: &str, message_id: i64, reason: &str) {
    let text = device.state_value(space, LAST_SKIPPED).await.unwrap();
    let skipped: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(skipped["message_id"], message_id, "{}", device.name);
    assert_eq!(skipped["reason"], reason, "{}", device.name);
}

fn sign_into(document: &mut Map<String, Value>, keys: &MemberKeys) -> Vec<u8> {
    let signature = space_crypto().sign(keys, &document_signing_message(document)).unwrap();
    document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
    canonical_json(&Value::Object(document.clone()))
}

/// `sender` changes their keys at `epoch` and commits to a key that nobody is granted. The members it grants are the
/// ones `viewer` knows.
async fn post_bad_keys(sender: &Device, viewer: &Device, space: &str, epoch: i64) {
    let crypto = space_crypto();
    let context = sender.context(space).await;
    let keys = member_keys(sender, space).await;
    let rotated = || {
        let mut keyring = context.keyring.clone();
        while keyring.current_epoch < epoch {
            keyring = sync_support::crypto().rotate_keyring(&keyring).unwrap();
        }
        keyring
    };
    let (granted, committed) = (rotated(), rotated());

    let renewed = crypto.generate_member_keys(keys.key_version + 1);
    let sign_pub = crypto.sign_public_key(&renewed).unwrap();
    let box_pub = crypto.box_public_key(&renewed).unwrap();
    let proof = rekey_proof_message(space, sender.user_id, renewed.key_version, &sign_pub, &box_pub);
    let rekey = Rekey {
        key_version: renewed.key_version,
        proof: crypto.sign(&renewed, &proof).unwrap(),
        sign_pub,
        box_pub,
    };
    let mut grants = BTreeMap::new();
    for member in viewer.shared.repository.members(space, false).await.unwrap() {
        let (key_version, box_pub) = if member.user_id == sender.user_id {
            (rekey.key_version, &rekey.box_pub)
        } else {
            (member.key_version, &member.box_pub)
        };
        let sealed = crypto
            .seal_for_member(box_pub, &keyring_bytes(&granted), &keys_grant_aad(space, epoch))
            .unwrap();
        grants.insert(member.user_id, KeysGrant { key_version, sealed });
    }
    let mut document = SpaceKeysMessage::unsigned_document(
        space,
        epoch,
        (sender.user_id, keys.key_version),
        Some(&rekey),
        &[],
        &grants,
        &key_commitment(space, epoch, &committed.keys[&epoch]),
    );
    let bytes = sign_into(&mut document, &keys);
    sender
        .runtime
        .transport
        .post_sync_document(&context.layout, SyncMessageKind::Keys, &bytes)
        .await
        .unwrap();
}

async fn join_state(device: &Device) -> JoinState {
    device.spaces().joins().await.unwrap()[0].state
}

// S4 -----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s4_a_removed_member_is_locked_out_and_the_others_go_on() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family {
        ana,
        carlos,
        beto,
        space,
    } = family(&world).await;
    ana.add_asset(&space, "asset_ana").await;
    settle(&[&ana, &carlos, &beto]).await;
    assert!(carlos.has_asset("asset_ana"));
    let old_keyring = carlos.context(&space).await.keyring;
    let carlos_keys = member_keys(&carlos, &space).await;

    assert!(ana.spaces().remove_member(&space, CARLOS).await.unwrap());
    assert!(world.channels_of(CARLOS, &space).is_empty(), "out of Telegram at once");
    assert_eq!(ana.overview(&space).await.pending_removals, [CARLOS]);
    settle(&[&ana, &beto]).await;
    assert!(ana.overview(&space).await.pending_removals.is_empty());
    for device in [&ana, &beto] {
        assert_eq!(device.members(&space).await, [ANA, BETO], "{}", device.name);
        assert_eq!(device.epoch(&space).await, 2, "{}", device.name);
    }

    // Carlos cannot post any more; whatever still arrives with the old key counts for nobody.
    let forged = post_batch(&beto, &space, &old_keyring, (CARLOS, &carlos_keys), "asset_forged").await;
    for device in [&ana, &beto] {
        device.cycle().await;
        assert_skipped(device, &space, forged, "below_epoch_floor").await;
        assert!(!device.has_asset("asset_forged"), "{}", device.name);
    }
    beto.add_asset(&space, "asset_beto").await;
    settle(&[&ana, &beto]).await;
    assert!(ana.has_asset("asset_beto"));
    assert_eq!(ana.added_by("asset_beto"), Some(BETO));

    // Three refusals over ten minutes: Carlos's device takes it as a removal.
    for _ in 0..2 {
        carlos.cycle().await;
        assert!(carlos.is_mounted(&space).await, "one refusal is not enough");
        world.clock.advance(300.0);
    }
    carlos.cycle().await;
    assert!(!carlos.is_mounted(&space).await);
    assert_eq!(carlos.overview(&space).await.info.state, SpaceState::Removed);
    assert!(!carlos.has_asset("asset_ana"));
    assert_eq!(carlos.leftovers(&space), Vec::<String>::new());
}

// S5 -----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s5_the_keys_of_a_lost_device_stop_working() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family {
        ana,
        carlos,
        beto,
        space,
    } = family(&world).await;
    let phone = world.second_device("ana-phone", &ana).await;
    settle(&[&ana, &phone]).await;
    assert!(phone.is_mounted(&space).await);
    let old_keyring = phone.context(&space).await.keyring;
    let old_keys = member_keys(&phone, &space).await;
    assert!(
        old_keys == member_keys(&ana, &space).await,
        "one person, one pair of keys"
    );

    // The phone is gone: from here on only its Telegram session and its keys are used.
    ana.spaces().device_removed(&phone.device_id()).await.unwrap();
    settle(&[&ana, &carlos, &beto]).await;
    assert_eq!(ana.key_version(&space).await, 2);
    for device in [&ana, &carlos, &beto] {
        assert_eq!(device.epoch(&space).await, 2, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS, BETO], "{}", device.name);
        let row = device.shared.repository.member(&space, ANA).await.unwrap().unwrap();
        assert_eq!(row.key_version, 2, "{}", device.name);
    }

    // Not even with the new space key do the old member keys sign for Ana.
    let new_keyring = ana.context(&space).await.keyring;
    for (keyring, reason) in [(&new_keyring, "key_version"), (&old_keyring, "below_epoch_floor")] {
        let forged = post_batch(&phone, &space, keyring, (ANA, &old_keys), "asset_forged").await;
        for device in [&ana, &carlos, &beto] {
            device.cycle().await;
            assert_skipped(device, &space, forged, reason).await;
            assert!(!device.has_asset("asset_forged"), "{}", device.name);
        }
    }

    ana.add_asset(&space, "asset_ana").await;
    carlos.add_asset(&space, "asset_carlos").await;
    settle(&[&ana, &carlos, &beto]).await;
    for device in [&ana, &carlos, &beto] {
        assert_eq!(device.added_by("asset_ana"), Some(ANA), "{}", device.name);
        assert_eq!(device.added_by("asset_carlos"), Some(CARLOS), "{}", device.name);
    }
}

// S10 ----------------------------------------------------------------------------------------------------------

/// Ana approves Carlos and goes offline for `days`, while his device introduces itself.
async fn owner_away_between_approval_and_grant(days: f64) {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    approve(&ana, &carlos, &space, &view.invite.id).await;

    carlos.cycle().await;
    assert_eq!(join_state(&carlos).await, JoinState::Joining);
    world.clock.advance(days * DAY);
    carlos.cycle().await;
    assert_eq!(
        join_state(&carlos).await,
        JoinState::Joining,
        "still waiting for the keys"
    );
    assert!(!carlos.is_mounted(&space).await);
    assert_eq!(ana.members(&space).await, [ANA]);

    settle(&[&ana, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(join_state(&carlos).await, JoinState::Completed);
    for device in [&ana, &carlos] {
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
    }
    let invite = ana.shared.invites.invite(&view.invite.id).await.unwrap().unwrap();
    assert_eq!(invite.state, InviteState::Completed);
}

#[tokio::test]
async fn s10_the_grant_waits_for_the_owner_to_come_back() {
    owner_away_between_approval_and_grant(3.0).await;
}

#[tokio::test]
async fn s10_a_hello_in_time_is_answered_after_the_invitation_expired() {
    owner_away_between_approval_and_grant(8.0).await;
}

#[tokio::test]
async fn s10_an_approval_nobody_answers_ends_with_the_invitation() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    approve(&ana, &carlos, &space, &view.invite.id).await;
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);

    world.clock.advance(8.0 * DAY);
    ana.cycle().await;
    let invite = ana.shared.invites.invite(&view.invite.id).await.unwrap().unwrap();
    assert_eq!(invite.state, InviteState::Expired);
    assert!(world.channels_of(CARLOS, &space).is_empty());
    assert_eq!(ana.members(&space).await, [ANA]);
    carlos.cycle().await;
    assert_eq!(join_state(&carlos).await, JoinState::Expired);
}

// S11 ----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn s11_safety_emojis_differ_when_the_registry_has_other_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family {
        ana,
        carlos,
        beto,
        space,
    } = family(&world).await;
    for (left, right) in [(&ana, &carlos), (&carlos, &beto), (&ana, &beto)] {
        let shown = left.spaces().safety_emojis(&space, right.user_id).await.unwrap();
        assert_eq!(shown.len(), 10);
        assert_eq!(shown, right.spaces().safety_emojis(&space, left.user_id).await.unwrap());
    }

    // Someone's keys were registered as Carlos's, and that is what every device received, his own too.
    let crypto = space_crypto();
    let other = crypto.sign_public_key(&crypto.generate_member_keys(1)).unwrap();
    let sql = format!(
        "UPDATE space_members SET sign_pub = '{}' WHERE space_id = '{space}' AND user_id = {CARLOS}",
        b64url_encode(&other)
    );
    for device in [&ana, &carlos, &beto] {
        device
            .db
            .with_conn(|conn| conn.execute_batch(&sql).map_err(DbError::from))
            .unwrap();
    }
    for other in [&ana, &beto] {
        assert_ne!(
            other.spaces().safety_emojis(&space, CARLOS).await.unwrap(),
            carlos.spaces().safety_emojis(&space, other.user_id).await.unwrap(),
            "{}",
            other.name
        );
    }
}

/// What a holder of `link` who claims to be `user_id` posts to introduce `keys`.
fn hello_as(link: &InviteLink, user_id: i64, keys: &MemberKeys) -> Vec<u8> {
    let crypto = space_crypto();
    let mut hello = SpaceHello::untagged_document(
        &link.space_id,
        &link.invite_id,
        user_id,
        "Carlos Ruiz",
        None,
        1,
        &crypto.sign_public_key(keys).unwrap(),
        &crypto.box_public_key(keys).unwrap(),
    );
    let tag = crypto
        .invite_tag(&link.secret, &link.invite_id, &SpaceHello::tag_message(&hello))
        .unwrap();
    hello.insert(TAG_FIELD.into(), Value::from(b64url_encode(&tag)));
    sign_into(&mut hello, keys)
}

#[tokio::test]
async fn s11_a_hello_without_the_link_secret_admits_nobody() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    approve(&ana, &carlos, &space, &view.invite.id).await;

    // Everything is right but the secret.
    let crypto = space_crypto();
    let guess = InviteLink {
        secret: vec![7; 32],
        ..link.clone()
    };
    let bytes = hello_as(&guess, CARLOS, &crypto.generate_member_keys(1));
    assert!(SpaceHello::parse(&bytes).is_some());
    let layout = ana.context(&space).await.layout;
    carlos
        .runtime
        .transport
        .post_sync_document(&layout, SyncMessageKind::Invite, &bytes)
        .await
        .unwrap();
    for _ in 0..3 {
        ana.cycle().await;
    }
    assert_eq!(ana.members(&space).await, [ANA]);
    let posted = documents(&ana, &space, SyncMessageKind::Invite).await;
    assert!(
        posted
            .iter()
            .all(|(_, bytes)| SpaceGrantDocument::parse(bytes).is_none())
    );

    // The device that has the link gets in, with its own keys.
    settle(&[&ana, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    let row = ana.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    let keys = member_keys(&carlos, &space).await;
    assert_eq!(row.sign_pub, crypto.sign_public_key(&keys).unwrap());
}

/// What Ana would grant a guest who has `link`.
async fn grant_content(owner: &Device, space: &str, link: &InviteLink) -> GrantSecrets {
    let context = owner.context(space).await;
    GrantSecrets {
        keyring: context.keyring.clone(),
        files_channel_id: context.layout.files_channel_id,
        sync_channel_id: context.layout.sync_channel_id,
        created_at: owner.clock.now(),
        name: Some("Familia".into()),
        color: None,
        owner: OwnerKeys {
            user_id: ANA,
            key_version: link.owner_key_version,
            keys: BTreeMap::from([(link.owner_key_version, link.owner_sign_pub.clone())]),
        },
        member_key_version: None,
    }
}

async fn hello_of(reader: &Device, space: &str, user_id: i64) -> SpaceHello {
    let documents = documents(reader, space, SyncMessageKind::Invite).await;
    documents
        .iter()
        .filter_map(|(_, bytes)| SpaceHello::parse(bytes))
        .find(|hello| hello.user_id == user_id)
        .unwrap()
}

/// `poster` answers `hello` with `content`, signed with their own keys.
async fn post_grant(poster: &Device, space: &str, hello: &SpaceHello, content: &GrantSecrets) {
    let aad = invite_grant_aad(space, &hello.invite_id);
    let sealed = space_crypto()
        .seal_for_member(&hello.box_pub, &content.to_bytes(), &aad)
        .unwrap();
    let mut grant = SpaceGrantDocument::unsigned_document(space, &hello.invite_id, hello.user_id, 1, &sealed);
    let bytes = sign_into(&mut grant, &member_keys(poster, space).await);
    post_invite_document(poster, space, &bytes).await;
}

async fn post_invite_document(poster: &Device, space: &str, bytes: &[u8]) {
    let layout = poster.context(space).await.layout;
    poster
        .runtime
        .transport
        .post_sync_document(&layout, SyncMessageKind::Invite, bytes)
        .await
        .unwrap();
}

#[tokio::test]
async fn s11_a_grant_the_organizer_did_not_sign_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let beto = world.person("beto", BETO).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &beto, &space).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    approve(&ana, &carlos, &space, &view.invite.id).await;
    carlos.cycle().await;
    let hello = hello_of(&ana, &space, CARLOS).await;

    // Beto answers before Ana does, with keys of his own.
    let forged = GrantSecrets {
        keyring: sync_support::crypto().generate_keyring(&space).unwrap(),
        ..grant_content(&beto, &space, &link).await
    };
    post_grant(&beto, &space, &hello, &forged).await;
    // And once more as if Ana had changed hers: that would end the join if anybody could say it.
    let mut newer = forged;
    newer.owner.key_version += 1;
    let made_up = space_crypto().generate_member_keys(newer.owner.key_version);
    newer.owner.keys.insert(
        newer.owner.key_version,
        space_crypto().sign_public_key(&made_up).unwrap(),
    );
    post_grant(&beto, &space, &hello, &newer).await;
    carlos.cycle().await;
    assert!(!carlos.is_mounted(&space).await);
    assert_eq!(join_state(&carlos).await, JoinState::Joining);

    // Ana does not take them for hers either: her grant follows, and that is the one that counts.
    settle(&[&ana, &beto, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    assert!(carlos.context(&space).await.keyring == ana.context(&space).await.keyring);
    assert_eq!(carlos.members(&space).await, [ANA, CARLOS, BETO]);
}

#[tokio::test]
async fn a_good_grant_counts_however_far_it_is_behind_a_bad_one() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    approve(&ana, &carlos, &space, &view.invite.id).await;
    carlos.reconcile().await;
    let hello = hello_of(&ana, &space, CARLOS).await;

    let good = grant_content(&ana, &space, &link).await;
    let bad = GrantSecrets {
        files_channel_id: good.files_channel_id - 1,
        ..good.clone()
    };
    post_grant(&ana, &space, &hello, &bad).await;
    // More than the join reads at a time.
    for _ in 0..101 {
        post_invite_document(&ana, &space, b"{}").await;
    }
    post_grant(&ana, &space, &hello, &good).await;
    carlos.reconcile().await;
    assert!(carlos.is_mounted(&space).await);
}

// Keys changed or lost in the middle of a join -------------------------------------------------------------------

/// Carlos introduced himself and Ana's device just wrote him down; he has no keys yet. Returns the invitation's id.
async fn registered_without_keys(ana: &Device, carlos: &Device, space: &str) -> String {
    let view = ask_to_join(ana, carlos, space).await;
    approve(ana, carlos, space, &view.invite.id).await;
    carlos.cycle().await;
    assert_eq!(join_state(carlos).await, JoinState::Joining);
    ana.reconcile().await;
    assert_eq!(ana.members(space).await, [ANA, CARLOS]);
    view.invite.id
}

#[tokio::test]
async fn new_keys_of_the_organizer_wait_for_the_grant_of_a_registered_member() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    registered_without_keys(&ana, &carlos, &space).await;

    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    settle(&[&ana, &carlos]).await;
    assert_eq!(join_state(&carlos).await, JoinState::Completed);
    assert!(carlos.is_mounted(&space).await);
    for device in [&ana, &carlos] {
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
        assert_eq!(device.epoch(&space).await, 2, "{}: and then they change", device.name);
    }
    assert_eq!(ana.key_version(&space).await, 2);
}

#[tokio::test]
async fn a_guest_left_without_keys_by_a_re_key_is_told_and_comes_back_with_a_new_invitation() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let invite_id = registered_without_keys(&ana, &carlos, &space).await;
    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    assert!(keys_messages(&ana, &space).await.is_empty(), "held");

    // A lost phone does not keep working for longer than this.
    world.clock.advance(16.0 * 60.0);
    for _ in 0..2 {
        ana.sync_space(&space).await.unwrap();
    }
    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    assert_eq!(keys_messages(&ana, &space).await.len(), 1);
    ana.sync_space(&space).await.unwrap();
    settle(&[&ana]).await;
    assert_eq!(ana.key_version(&space).await, 2);
    let invite = ana.shared.invites.invite(&invite_id).await.unwrap().unwrap();
    assert_eq!(invite.state, InviteState::Revoked);
    let ended = ana.spaces().invite(&space, &invite_id).await.unwrap().outcome.unwrap();
    assert_eq!((ended.result, ended.user_id), (InviteResult::KeysChanged, Some(CARLOS)));

    carlos.cycle().await;
    let join = carlos.spaces().joins().await.unwrap().remove(0);
    assert_eq!(
        (join.state, join.error_code.as_deref()),
        (JoinState::Failed, Some(SPACE_INVITE_STALE))
    );
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2, "he is still in");
    assert_eq!(ana.members(&space).await, [ANA, CARLOS]);

    let view = ask_to_join(&ana, &carlos, &space).await;
    ana.cycle().await;
    approve(&ana, &carlos, &space, &view.invite.id).await;
    settle(&[&ana, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(carlos.key_version(&space).await, 2);
    assert_eq!(carlos.epoch(&space).await, ana.epoch(&space).await);
}

#[tokio::test]
async fn a_member_whose_only_device_was_lost_gets_new_keys_with_a_new_approval() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let beto = world.person("beto", BETO).await;
    let lost = world.person("carlos-lost", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &beto, &space).await;
    let carlos = world.second_device("carlos", &lost).await;
    registered_with_others(&ana, &beto, &lost, &space).await;
    let secret = lost
        .key_store
        .get_sync(&join_store_name(&join_id(&lost).await))
        .unwrap();
    let old_keys = JoinSecret::from_bytes(&secret.unwrap()).unwrap().member;
    // The grant goes to a device that is gone.
    settle(&[&ana, &beto]).await;
    let old_keyring = ana.context(&space).await.keyring;
    drop(lost);

    let view = ask_to_join(&ana, &carlos, &space).await;
    settle(&[&ana, &beto, &carlos]).await;
    let invites = ana.spaces().invites(&space).await.unwrap();
    assert_eq!(invites.len(), 1);
    let shown = &invites[0].readmissions;
    assert_eq!(shown.len(), 1, "Ana sees what she is asked for");
    assert_eq!(shown[0].user_id, CARLOS);
    // Before she decides, both screens show the same emojis for the new keys.
    let on_carlos = carlos
        .spaces()
        .join_safety_emojis(&join_id(&carlos).await)
        .await
        .unwrap();
    assert!(!on_carlos.is_empty());
    assert_eq!(shown[0].safety_emojis, on_carlos);
    let id = join_id(&carlos).await;
    assert_eq!(
        carlos.spaces().join_status(&id).await.unwrap().state,
        JoinState::Joining
    );
    assert!(carlos.spaces().join_readmission(&id).await.unwrap());
    assert_eq!(invites[0].requests[0].state, RequestState::Pending);
    assert_eq!(invites[0].requests[0].is_contact, None, "nobody asked Telegram");
    assert!(!carlos.is_mounted(&space).await, "nothing happens before she decides");
    let row = ana.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    assert_eq!((row.key_version, ana.epoch(&space).await), (1, 1));

    approve(&ana, &carlos, &space, &view.invite.id).await;
    settle(&[&ana, &carlos, &beto]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(carlos.key_version(&space).await, 2);
    let ended = ana
        .spaces()
        .invite(&space, &view.invite.id)
        .await
        .unwrap()
        .outcome
        .unwrap();
    assert_eq!((ended.result, ended.user_id), (InviteResult::Granted, Some(CARLOS)));
    assert!(ended.readmission);
    for device in [&ana, &beto, &carlos] {
        assert_eq!(device.epoch(&space).await, 2, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS, BETO], "{}", device.name);
        let row = device.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
        assert_eq!(row.key_version, 2, "{}", device.name);
    }
    carlos.add_asset(&space, "asset_carlos").await;
    settle(&[&carlos, &ana, &beto]).await;
    assert_eq!(ana.added_by("asset_carlos"), Some(CARLOS));

    // Whoever has the lost device signs for nobody.
    let new_keyring = ana.context(&space).await.keyring;
    for (keyring, reason) in [(&new_keyring, "key_version"), (&old_keyring, "below_epoch_floor")] {
        let forged = post_batch(&carlos, &space, keyring, (CARLOS, &old_keys), "asset_forged").await;
        for device in [&ana, &beto] {
            device.cycle().await;
            assert_skipped(device, &space, forged, reason).await;
            assert!(!device.has_asset("asset_forged"), "{}", device.name);
        }
    }
}

async fn join_id(device: &Device) -> String {
    device.spaces().joins().await.unwrap()[0].id.clone()
}

/// [`registered_without_keys`] in a space that has `other` too.
async fn registered_with_others(owner: &Device, other: &Device, guest: &Device, space: &str) {
    let view = ask_to_join(owner, guest, space).await;
    approve(owner, guest, space, &view.invite.id).await;
    guest.cycle().await;
    assert_eq!(join_state(guest).await, JoinState::Joining);
    owner.reconcile().await;
    assert_eq!(
        owner.members(space).await,
        [owner.user_id, guest.user_id, other.user_id]
    );
}

/// The keys and the hello of one invitation Carlos opened with `phone` and another he opened with `laptop`: Ana gave the
/// phone its keys and the phone does not know yet. Returns the laptop's join and its invitation.
async fn two_invitations_for_one_person(
    ana: &Device,
    phone: &Device,
    laptop: &Device,
    space: &str,
) -> (String, String) {
    let first = ask_to_join(ana, phone, space).await;
    let second = ana.spaces().create_invite(space).await.unwrap();
    approve(ana, phone, space, &first.invite.id).await;
    phone.reconcile().await;
    let join = laptop.spaces().join(second.web_link.as_ref().unwrap()).await.unwrap();
    assert_eq!(join.state, JoinState::Joining, "it introduced itself");
    for _ in 0..4 {
        ana.cycle().await;
    }
    assert_eq!(ana.members(space).await, [ANA, CARLOS]);
    let invites = ana.spaces().invites(space).await.unwrap();
    assert_eq!(invites.len(), 1, "the phone's is finished");
    assert_eq!(invites[0].readmissions.len(), 1, "the laptop asks for new keys");
    (join.id, second.invite.id)
}

fn has_join_keys(device: &Device, join_id: &str) -> bool {
    device.key_store.get_sync(&join_store_name(join_id)).unwrap().is_some()
}

/// Every device of Carlos holds the keys the space has for him, and what they sign counts.
async fn assert_carlos_is_well(world: &World, ana: &Device, devices: [&Device; 2], space: &str) {
    let everyone = [ana, devices[0], devices[1]];
    settle(&everyone).await;
    // What only a look now and then finds.
    world.clock.advance(11.0 * 60.0);
    settle(&everyone).await;
    let row = ana.shared.repository.member(space, CARLOS).await.unwrap().unwrap();
    assert_eq!(row.key_version, 2);
    for (index, device) in devices.into_iter().enumerate() {
        let name = &device.name;
        assert!(device.is_mounted(space).await, "{name}");
        let keys = member_keys(device, space).await;
        assert_eq!(row.sign_pub, space_crypto().sign_public_key(&keys).unwrap(), "{name}");
        let asset_id = format!("asset_{index}");
        device.add_asset(space, &asset_id).await;
        settle(&everyone).await;
        assert_eq!(ana.added_by(&asset_id), Some(CARLOS), "{name}");
    }
}

#[tokio::test]
async fn a_hello_another_device_overtook_keeps_its_keys_until_it_is_settled() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let phone = world.person("carlos-phone", CARLOS).await;
    let laptop = world.second_device("carlos-laptop", &phone).await;
    let space = create_space(&ana).await;
    let (join_id, invite_id) = two_invitations_for_one_person(&ana, &phone, &laptop, &space).await;
    let shown = as_shown(&ana, &space, &invite_id, CARLOS).await;

    // The phone gets its grant, and the laptop the space from the phone.
    for device in [&phone, &phone, &laptop, &laptop] {
        device.cycle().await;
    }
    for device in [&phone, &laptop] {
        assert_eq!(device.key_version(&space).await, 1, "{}", device.name);
    }
    let join = laptop.spaces().join_status(&join_id).await.unwrap();
    assert_eq!(join.state, JoinState::Completed);
    assert!(has_join_keys(&laptop, &join_id), "Ana may be about to register them");
    let posted = documents(&ana, &space, SyncMessageKind::Invite).await;
    let withdrawn = posted
        .iter()
        .filter_map(|(_, bytes)| SpaceHello::parse(bytes))
        .all(|hello| hello.invite_id != invite_id);
    assert!(withdrawn, "nobody else has to answer it");

    // She read it before that.
    ana.spaces().approve_request(&space, &invite_id, &shown).await.unwrap();
    assert_carlos_is_well(&world, &ana, [&laptop, &phone], &space).await;
    assert!(!has_join_keys(&laptop, &join_id));
}

#[tokio::test]
async fn a_lost_device_that_returns_with_an_old_grant_does_not_undo_a_readmission() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let phone = world.person("carlos-phone", CARLOS).await;
    let laptop = world.second_device("carlos-laptop", &phone).await;
    let space = create_space(&ana).await;
    let (join_id, invite_id) = two_invitations_for_one_person(&ana, &phone, &laptop, &space).await;
    approve(&ana, &laptop, &space, &invite_id).await;
    settle(&[&ana]).await;
    let row = ana.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    assert_eq!(row.key_version, 2);

    // The laptop's grant waits in the channel, and the phone takes its own first.
    for _ in 0..2 {
        phone.cycle().await;
    }
    assert_eq!(phone.key_version(&space).await, 1);
    laptop.sync_personal().await;
    assert_eq!(laptop.key_version(&space).await, 1, "the phone told it");
    assert_carlos_is_well(&world, &ana, [&laptop, &phone], &space).await;
    assert!(!has_join_keys(&laptop, &join_id));
}

#[tokio::test]
async fn a_member_who_still_signs_is_not_given_new_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let phone = world.person("carlos-phone", CARLOS).await;
    let laptop = world.second_device("carlos-laptop", &phone).await;
    let space = create_space(&ana).await;
    let (_, invite_id) = two_invitations_for_one_person(&ana, &phone, &laptop, &space).await;
    let shown = as_shown(&ana, &space, &invite_id, CARLOS).await;

    settle(&[&phone, &ana]).await;
    phone.add_asset(&space, "asset_phone").await;
    settle(&[&phone, &ana]).await;
    assert_eq!(ana.added_by("asset_phone"), Some(CARLOS));
    let invites = ana.spaces().invites(&space).await.unwrap();
    assert!(invites[0].readmissions.is_empty());
    assert_eq!(invites[0].requests[0].state, RequestState::Dismissed);
    let late = ana.spaces().approve_request(&space, &invite_id, &shown).await;
    assert_eq!(late.unwrap_err().code, SPACE_REQUEST_NOT_FOUND);
    let row = ana.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    assert_eq!(row.key_version, 1);
}

#[tokio::test]
async fn a_member_who_claims_to_be_another_gets_nothing_without_the_emojis() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family {
        ana,
        carlos,
        beto,
        space,
    } = family(&world).await;
    let view = ana.spaces().create_invite(&space).await.unwrap();
    let invite_id = view.invite.id.as_str();
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    let crypto = space_crypto();
    let intruder = crypto.generate_member_keys(1);
    post_invite_document(&beto, &space, &hello_as(&link, CARLOS, &intruder)).await;
    for _ in 0..2 {
        ana.cycle().await;
    }

    let shown = ana.spaces().invites(&space).await.unwrap()[0].readmissions.clone();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].user_id, CARLOS);
    assert_eq!(shown[0].sign_pub, crypto.sign_public_key(&intruder).unwrap());
    let known = ana.spaces().safety_emojis(&space, CARLOS).await.unwrap();
    assert_ne!(shown[0].safety_emojis, known, "Carlos sees others");

    let approve = async |sign_pub: Option<Vec<u8>>, emojis_match: bool| {
        let approval = RequestApproval {
            user_id: CARLOS,
            sign_pub,
            emojis_match,
        };
        let result = ana.spaces().approve_request(&space, invite_id, &approval).await;
        result.unwrap_err().code
    };
    let intruder_pub = shown[0].sign_pub.clone();
    assert_eq!(
        approve(None, false).await,
        SPACE_READMISSION_UNCONFIRMED,
        "as someone new"
    );
    assert_eq!(approve(Some(intruder_pub), false).await, SPACE_READMISSION_UNCONFIRMED);
    assert_eq!(approve(Some(vec![9; 32]), true).await, SPACE_REQUEST_CHANGED);
    settle(&[&ana, &beto, &carlos]).await;
    for device in [&ana, &beto, &carlos] {
        let row = device.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
        assert_eq!((row.key_version, device.epoch(&space).await), (1, 1), "{}", device.name);
    }
}

/// Beto, who holds `link`, introduces himself as `count` people nobody knows.
async fn flood(beto: &Device, space: &str, link: &InviteLink, count: i64) {
    let keys = space_crypto().generate_member_keys(1);
    for user_id in 0..count {
        post_invite_document(beto, space, &hello_as(link, 9_000_000 + user_id, &keys)).await;
    }
}

#[tokio::test]
async fn a_flood_of_hellos_hides_no_real_one() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let beto = world.person("beto", BETO).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    admit(&ana, &beto, &space).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana, &beto]).await;

    // A member who asks again.
    let view = ana.spaces().create_invite(&space).await.unwrap();
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    flood(&beto, &space, &link, 60).await;
    let new_keys = space_crypto().generate_member_keys(1);
    post_invite_document(&beto, &space, &hello_as(&link, BETO, &new_keys)).await;
    for _ in 0..2 {
        ana.cycle().await;
    }
    let shown = as_shown(&ana, &space, &view.invite.id, BETO).await;
    assert_eq!(shown.sign_pub, Some(space_crypto().sign_public_key(&new_keys).unwrap()));
    ana.spaces().revoke_invite(&space, &view.invite.id).await.unwrap();

    // Someone new, whom one device approved and whose hello the other read before it heard of that.
    let view = ask_to_join(&ana, &carlos, &space).await;
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    ana.cycle().await;
    laptop.cycle().await;
    flood(&beto, &space, &link, 60).await;
    ana.spaces()
        .approve_request(&space, &view.invite.id, &without_keys(CARLOS))
        .await
        .unwrap();
    carlos.reconcile().await;
    laptop.sync_space(&space).await.unwrap();
    laptop.reconcile().await;
    ana.sync_personal().await;
    settle(&[&laptop, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
}

#[tokio::test]
async fn a_device_that_did_not_read_the_channel_puts_nobody_out() {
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

    // Ana's first device registers Carlos and changes its keys before his grant, which ends the invitation.
    carlos.cycle().await;
    ana.reconcile().await;
    assert_eq!(ana.members(&space).await, [ANA, CARLOS]);
    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    world.clock.advance(16.0 * 60.0);
    for _ in 0..2 {
        ana.sync_space(&space).await.unwrap();
    }
    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    ana.sync_space(&space).await.unwrap();
    settle(&[&ana]).await;
    let invite = ana.shared.invites.invite(&view.invite.id).await.unwrap().unwrap();
    assert_eq!(invite.state, InviteState::Revoked);

    // The other one hears that it ended, but not of Carlos.
    laptop.sync_personal().await;
    let invite = laptop.shared.invites.invite(&view.invite.id).await.unwrap().unwrap();
    assert_eq!(invite.state, InviteState::Revoked);
    assert_eq!(laptop.members(&space).await, [ANA]);
    assert!(laptop.reconcile().await.pending, "it is not done with the invitation");
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);

    for _ in 0..2 {
        settle(&[&laptop, &ana]).await;
    }
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);
    for device in [&ana, &laptop] {
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
        assert!(
            device.overview(&space).await.pending_removals.is_empty(),
            "{}",
            device.name
        );
    }
}

#[tokio::test]
async fn an_established_member_who_loses_an_invitation_to_someone_else_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let lost = world.person("carlos-lost", CARLOS).await;
    let carlos = world.second_device("carlos", &lost).await;
    let space = create_space(&ana).await;
    registered_without_keys(&ana, &lost, &space).await;
    settle(&[&ana]).await;
    drop(lost);

    // Ana gives Carlos new keys with an invitation, on this device.
    let view = ask_to_join(&ana, &carlos, &space).await;
    for _ in 0..2 {
        ana.cycle().await;
    }
    approve(&ana, &carlos, &space, &view.invite.id).await;
    ana.reconcile().await;
    for _ in 0..2 {
        ana.sync_space(&space).await.unwrap();
    }
    let row = ana.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    assert_eq!(row.key_version, 2);

    // On her other one she approved Beto with the same link, and his grant came first.
    let documents = documents(&ana, &space, SyncMessageKind::Invite).await;
    let hello = documents
        .iter()
        .filter_map(|(_, bytes)| SpaceHello::parse(bytes))
        .find(|hello| hello.invite_id == view.invite.id)
        .unwrap();
    let hello = SpaceHello { user_id: BETO, ..hello };
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    let content = grant_content(&ana, &space, &link).await;
    post_grant(&ana, &space, &hello, &content).await;
    for _ in 0..2 {
        settle(&[&ana]).await;
    }
    let invite = ana.shared.invites.invite(&view.invite.id).await.unwrap().unwrap();
    assert_eq!(
        (invite.state, invite.approved_user_id),
        (InviteState::Completed, Some(BETO))
    );
    assert_eq!(ana.members(&space).await, [ANA, CARLOS]);
    assert!(ana.overview(&space).await.pending_removals.is_empty());
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);
}

#[tokio::test]
async fn a_guest_who_returns_after_the_invitation_ended_can_open_a_new_link() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    registered_without_keys(&ana, &carlos, &space).await;
    let old = join_id(&carlos).await;
    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    world.clock.advance(16.0 * 60.0);
    for _ in 0..2 {
        ana.sync_space(&space).await.unwrap();
    }
    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    ana.sync_space(&space).await.unwrap();
    settle(&[&ana]).await;

    // By now nobody can tell a closed link from an old one.
    world.clock.advance(8.0 * DAY);
    carlos.cycle().await;
    assert_eq!(join_state(&carlos).await, JoinState::Joining);
    let view = ask_to_join(&ana, &carlos, &space).await;
    let joins = carlos.spaces().joins().await.unwrap();
    let new = joins.iter().find(|join| join.invite_id == view.invite.id).unwrap();
    assert_eq!(new.state, JoinState::Joining);
    let replaced = carlos.spaces().join_status(&old).await.unwrap();
    assert_eq!(replaced.state, JoinState::Expired);
    assert!(has_join_keys(&carlos, &old), "Ana could still answer it");

    for _ in 0..2 {
        ana.cycle().await;
    }
    approve(&ana, &carlos, &space, &view.invite.id).await;
    settle(&[&ana, &carlos]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(carlos.key_version(&space).await, 2);
    assert!(!has_join_keys(&carlos, &new.id));
    world.clock.advance(30.0 * DAY);
    carlos.cycle().await;
    assert!(!has_join_keys(&carlos, &old));
}

// S35-R3 ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn r3_a_repair_takes_the_offender_out_of_telegram_before_it_writes_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family {
        ana,
        carlos,
        beto,
        space,
    } = family(&world).await;
    post_bad_keys(&beto, &ana, &space, 2).await;
    carlos.add_asset(&space, "asset_carlos").await;
    for device in [&ana, &carlos] {
        device.cycle().await;
        let error = device.overview(&space).await.sync_error;
        assert_eq!(error.as_deref(), Some(SPACE_KEYS_MISSING_CODE), "{}", device.name);
    }
    let refused = ana.spaces().create_invite(&space).await.unwrap_err();
    assert_eq!(refused.code, SPACE_KEYS_MISSING_CODE);
    // Ana is told whom it takes out before she decides; Carlos cannot repair anything.
    let forecast = RepairForecast {
        epoch: 2,
        removes: Some(SpacePerson {
            user_id: BETO,
            name: Some(display_name(BETO).to_string()),
        }),
    };
    assert_eq!(ana.overview(&space).await.repair, Some(forecast));
    assert_eq!(carlos.overview(&space).await.repair, None);

    // Telegram does not take Beto out: no new keys yet.
    ana.faults.plan(0, Fault::Before);
    ana.spaces().repair_access(&space).await.unwrap();
    assert!(ana.faults.heal());
    assert_eq!(world.channels_of(BETO, &space).len(), 2);
    assert_eq!(keys_messages(&ana, &space).await.len(), 1);
    let overview = ana.overview(&space).await;
    assert!(overview.repairing);
    assert_eq!(overview.pending_removals, [BETO]);

    // Both channels, and only then the keys message (which fails here).
    ana.faults.plan(2, Fault::Before);
    ana.reconcile().await;
    assert!(ana.faults.heal());
    assert!(world.channels_of(BETO, &space).is_empty());
    assert_eq!(keys_messages(&ana, &space).await.len(), 1);

    // Twice: the last epoch's snapshot and what Carlos has to send again come after the removal is done.
    settle(&[&ana, &carlos]).await;
    settle(&[&ana, &carlos]).await;
    for device in [&ana, &carlos] {
        // The repair is epoch 3, the removal epoch 4.
        assert_eq!(device.epoch(&space).await, 4, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
        let overview = device.overview(&space).await;
        assert_eq!((overview.sync_error, overview.repair), (None, None), "{}", device.name);
        assert_eq!(device.state_value(&space, SPACE_KEYS_MISSING).await, None);
        assert_eq!(device.added_by("asset_carlos"), Some(CARLOS), "{}", device.name);
    }
    let overview = ana.overview(&space).await;
    assert!(!overview.repairing && overview.pending_removals.is_empty());
    assert_eq!(
        keys_messages(&ana, &space).await.last().unwrap().removed_user_ids,
        [BETO]
    );
    assert_eq!(snapshot_epoch(&ana, &space).await, Some(4));
    ana.spaces().create_invite(&space).await.unwrap();
}

#[tokio::test]
async fn r3_a_repair_goes_on_past_every_bad_epoch() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family {
        ana,
        carlos,
        beto,
        space,
    } = family(&world).await;
    post_bad_keys(&beto, &ana, &space, 2).await;
    ana.cycle().await;
    // Carlos takes the epoch of Ana's repair with another bad message.
    post_bad_keys(&carlos, &ana, &space, 3).await;
    ana.spaces().repair_access(&space).await.unwrap();
    assert!(world.channels_of(BETO, &space).is_empty());
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);

    ana.cycle().await;
    assert!(world.channels_of(CARLOS, &space).is_empty());
    let overview = ana.overview(&space).await;
    assert!(overview.repairing);
    assert_eq!(overview.pending_removals, [BETO, CARLOS]);
    let epochs: Vec<i64> = keys_messages(&ana, &space)
        .await
        .iter()
        .map(|keys| keys.epoch)
        .collect();
    assert_eq!(epochs, [2, 3, 3, 4]);

    settle(&[&ana]).await;
    settle(&[&ana]).await;
    assert_eq!(ana.epoch(&space).await, 5);
    assert_eq!(ana.members(&space).await, [ANA]);
    let overview = ana.overview(&space).await;
    assert!(!overview.repairing && overview.pending_removals.is_empty());
    assert_eq!(overview.sync_error, None);
    assert_eq!(snapshot_epoch(&ana, &space).await, Some(5));
    ana.spaces().create_invite(&space).await.unwrap();
}

// S35-R7 ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn r7_a_removal_that_loses_its_epoch_is_posted_again() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family { ana, beto, space, .. } = family(&world).await;
    let pending = async || ana.overview(&space).await.pending_removals;

    ana.spaces().remove_member(&space, CARLOS).await.unwrap();
    ana.sync_space(&space).await.unwrap();
    // Beto knows of the removal, and his new keys get to the channel before Ana's keys message.
    beto.sync_space(&space).await.unwrap();
    assert_eq!(beto.members(&space).await, [ANA, BETO]);
    beto.spaces().request_rekey(&space, "dev_beto_old_phone").await.unwrap();
    ana.reconcile().await;
    let posted = keys_messages(&ana, &space).await;
    let summary: Vec<(i64, i64)> = posted.iter().map(|keys| (keys.epoch, keys.sender_user_id)).collect();
    assert_eq!(summary, [(2, BETO), (2, ANA)]);
    assert_eq!(pending().await, [CARLOS]);

    ana.sync_space(&space).await.unwrap();
    assert_eq!(ana.epoch(&space).await, 2);
    assert_eq!(pending().await, [CARLOS], "epoch 2 removed nobody");
    ana.reconcile().await;
    assert_eq!(pending().await, [CARLOS], "posted is not accepted");
    ana.reconcile().await;
    assert_eq!(keys_messages(&ana, &space).await.len(), 3, "and it is posted only once");

    ana.sync_space(&space).await.unwrap();
    ana.reconcile().await;
    assert!(pending().await.is_empty());
    settle(&[&ana, &beto]).await;
    for device in [&ana, &beto] {
        assert_eq!(device.epoch(&space).await, 3, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, BETO], "{}", device.name);
    }
    assert_eq!(beto.key_version(&space).await, 2);
    assert!(!beto.cycle().await.pending);
    let posted = keys_messages(&ana, &space).await;
    let last = posted.last().unwrap();
    assert_eq!((posted.len(), last.epoch), (3, 3));
    assert_eq!(last.removed_user_ids, [CARLOS]);
    assert_eq!(last.grants.keys().copied().collect::<Vec<_>>(), [ANA, BETO]);
}

// S35-R1 ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn r1_a_member_who_missed_a_deleted_keys_message_recovers_from_the_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let Family { ana, beto, space, .. } = family(&world).await;

    // Beto is offline while Ana removes Carlos, and the keys message is gone when he returns.
    ana.spaces().remove_member(&space, CARLOS).await.unwrap();
    settle(&[&ana]).await;
    ana.add_asset(&space, "asset_ana").await;
    settle(&[&ana]).await;
    assert_eq!(snapshot_epoch(&ana, &space).await, Some(2));
    let keys = documents(&ana, &space, SyncMessageKind::Keys).await;
    assert_eq!(keys.len(), 1);
    let layout = ana.context(&space).await.layout;
    let transport = &ana.runtime.transport;
    transport.delete_sync_messages(&layout, &[keys[0].0]).await.unwrap();

    beto.cycle().await;
    assert_eq!(beto.epoch(&space).await, 1);
    let error = beto.overview(&space).await.sync_error;
    assert_eq!(
        error.as_deref(),
        Some(SPACE_KEYS_MISSING_CODE),
        "he says so, and does not go on"
    );
    assert!(!beto.has_asset("asset_ana"));

    // Nobody has to join again: the next keys give him what he needs to open the snapshot.
    ana.spaces().repair_access(&space).await.unwrap();
    beto.cycle().await;
    assert_eq!(beto.overview(&space).await.sync_error, None);
    assert!(beto.has_asset("asset_ana"));
    beto.add_asset(&space, "asset_beto").await;
    settle(&[&ana, &beto]).await;
    for device in [&ana, &beto] {
        assert_eq!(device.epoch(&space).await, 3, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, BETO], "{}", device.name);
        assert_eq!(device.added_by("asset_beto"), Some(BETO), "{}", device.name);
    }
}

/// Someone keeps the key Ana's link was made with after she changed it, and says the invitation was for another account.
/// The channel's order tells their grant from the one Ana gave in time, also to a device that reads it all afterwards.
async fn grants_around_a_re_key(granted_in_time: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space = create_space(&ana).await;
    let laptop = world.second_device("ana-laptop", &ana).await;
    settle(&[&laptop, &ana]).await;
    let view = ask_to_join(&ana, &carlos, &space).await;
    let link = InviteLink::parse(view.web_link.as_ref().unwrap()).unwrap();
    approve(&ana, &carlos, &space, &view.invite.id).await;
    ana.sync_personal().await;
    laptop.sync_personal().await;
    carlos.cycle().await;
    ana.reconcile().await;
    assert_eq!(ana.members(&space).await, [ANA, CARLOS]);
    ana.sync_space(&space).await.unwrap();
    let hello = hello_of(&ana, &space, CARLOS).await;
    let old_keys = member_keys(&ana, &space).await;
    if granted_in_time {
        post_grant(&ana, &space, &hello, &grant_content(&ana, &space, &link).await).await;
    }

    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    world.clock.advance(16.0 * 60.0);
    for _ in 0..2 {
        ana.sync_space(&space).await.unwrap();
    }
    ana.spaces().request_rekey(&space, "dev_ana_old_phone").await.unwrap();
    assert_eq!(keys_messages(&ana, &space).await.len(), 1);
    let mut forged = SpaceGrantDocument::unsigned_document(&space, &view.invite.id, BETO, 1, b"sealed");
    let forged = sign_into(&mut forged, &old_keys);
    post_invite_document(&ana, &space, &forged).await;

    // The laptop reads the channel from the start, past what its own sync knows: it decides nothing yet.
    laptop.reconcile().await;
    let invite = laptop.shared.invites.invite(&view.invite.id).await.unwrap().unwrap();
    assert_eq!(
        (invite.state, invite.approved_user_id),
        (InviteState::Approved, Some(CARLOS))
    );

    settle(&[&ana]).await;
    let ended = ana
        .spaces()
        .invite(&space, &view.invite.id)
        .await
        .unwrap()
        .outcome
        .unwrap();
    let expected = if granted_in_time {
        InviteResult::Granted
    } else {
        InviteResult::KeysChanged
    };
    assert_eq!((ended.result, ended.user_id), (expected, Some(CARLOS)));
    settle(&[&ana, &laptop]).await;
    let retired = json!({"1": documents(&ana, &space, SyncMessageKind::Keys).await[0].0});
    for device in [&ana, &laptop] {
        let recorded = device.state(&space).get_value(SPACE_OWNER_RETIRED).await.unwrap();
        let recorded: Value = serde_json::from_str(&recorded.unwrap()).unwrap();
        assert_eq!(recorded, retired, "{}", device.name);
        assert_eq!(device.members(&space).await, [ANA, CARLOS], "{}", device.name);
        assert!(
            device.overview(&space).await.pending_removals.is_empty(),
            "{}",
            device.name
        );
    }
    assert_eq!(world.channels_of(CARLOS, &space).len(), 2);
}

#[tokio::test]
async fn a_retired_key_of_the_organizer_gives_an_invitation_to_nobody() {
    grants_around_a_re_key(false).await;
}

#[tokio::test]
async fn a_grant_from_before_a_re_key_still_counts_after_it() {
    grants_around_a_re_key(true).await;
}
