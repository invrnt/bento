//! Stage 35a: what the lifecycle service does with the keys of a space (journeys S4, S5, S10 and S11, requirements
//! S35-R1, R3 and R7), on whole devices over the fake Telegram cloud (architecture `shared-spaces.md`).

mod spaces_lifecycle_support;
mod spaces_support;
mod sync_support;

use std::collections::BTreeMap;

use bento_adapters::db::engine::DbError;
use bento_application::spaces::keyring_bytes;
use bento_application::sync::shared::SPACE_KEYS_MISSING_CODE;
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{
    SIG_FIELD, document_signing_message, invite_grant_aad, key_commitment, keys_grant_aad, rekey_proof_message,
};
use bento_domain::space_invites::{
    GrantSecrets, InviteLink, InviteState, JoinSecret, JoinState, RequestState, SPACE_INVITE_STALE, SpaceGrantDocument,
    SpaceHello, TAG_FIELD,
};
use bento_domain::space_membership::{MemberKeys, OwnerKeys, join_store_name};
use bento_domain::space_rules::{KeysGrant, Rekey, SpaceHeader, SpaceKeysMessage};
use bento_domain::spaces::SpaceState;
use bento_domain::sync::{SyncBatch, SyncEntity, SyncMessageKind, SyncOpKind};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{LAST_SKIPPED, SPACE_KEYS_MISSING};
use bento_domain::vault::canonical_json;
use bento_ports::repositories::ClockPort;
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{SpaceInviteRepositoryPort, SpaceRegistryPort};
use serde_json::{Map, Value};

use spaces_lifecycle_support::{Device, Fault, World, admit, approve, ask_to_join, create_space, settle};
use spaces_support::{ANA, BETO, CARLOS, asset_fields, hlc, raw_op, space_crypto};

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
    let intruder = crypto.generate_member_keys(1);
    let mut hello = SpaceHello::untagged_document(
        &space,
        &link.invite_id,
        CARLOS,
        "Carlos Ruiz",
        None,
        1,
        &crypto.sign_public_key(&intruder).unwrap(),
        &crypto.box_public_key(&intruder).unwrap(),
    );
    let tag = crypto
        .invite_tag(&[7; 32], &link.invite_id, &SpaceHello::tag_message(&hello))
        .unwrap();
    hello.insert(TAG_FIELD.into(), Value::from(b64url_encode(&tag)));
    let bytes = sign_into(&mut hello, &intruder);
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
    assert_eq!(invites[0].readmissions, [CARLOS], "Ana sees what she is asked for");
    assert_eq!(invites[0].requests[0].state, RequestState::Pending);
    assert!(!carlos.is_mounted(&space).await, "nothing happens before she decides");
    let row = ana.shared.repository.member(&space, CARLOS).await.unwrap().unwrap();
    assert_eq!((row.key_version, ana.epoch(&space).await), (1, 1));

    approve(&ana, &carlos, &space, &view.invite.id).await;
    settle(&[&ana, &carlos, &beto]).await;
    assert!(carlos.is_mounted(&space).await);
    assert_eq!(carlos.key_version(&space).await, 2);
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
        assert_eq!(device.overview(&space).await.sync_error, None, "{}", device.name);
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
