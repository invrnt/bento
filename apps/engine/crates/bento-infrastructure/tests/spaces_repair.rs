//! Stage 34: the owner's "Reparar acceso" after a keys message nobody can open, on the fake Telegram cloud with every
//! device running the full engine (architecture `shared-spaces.md` § Keys messages).

mod spaces_support;
mod sync_support;

use bento_application::spaces::keys::SPACE_SYNC_PENDING;
use bento_application::sync::shared::SPACE_KEYS_MISSING_CODE;
use bento_domain::space_membership::PendingMemberKeys;
use bento_domain::sync::SyncMessageKind;
use bento_domain::sync_state::SPACE_KEYS_MISSING;
use bento_ports::repositories::ClockPort;
use bento_ports::security::SpaceCryptoPort;
use spaces_support::*;

/// `sender` re-keys at epoch 2 with a commitment that matches no grant. Returns the message id.
async fn post_bogus_rekey(family: &Family, sender: &Person, others: &[&Person]) -> i64 {
    let vault = sync_support::crypto();
    let granted = vault.rotate_keyring(&family.keyring).unwrap();
    let committed = vault.rotate_keyring(&family.keyring).unwrap();
    let renewed = sender.crypto.generate_member_keys(2);
    let pending = PendingMemberKeys {
        epoch: 2,
        keys: renewed.clone(),
    };
    sender
        .sessions
        .add_pending_member_keys(SPACE, &[pending])
        .await
        .unwrap();
    let rekey = rekey_for(sender.user_id, &renewed);
    let mut grantees = vec![(sender.user_id, 2, rekey.box_pub.clone())];
    grantees.extend(others.iter().map(|person| (person.user_id, 1, person.box_pub())));
    let document = keys_document_committing(
        sender.user_id,
        &sender.keys,
        &granted,
        &committed.keys[&2],
        Some(&rekey),
        &[],
        &grantees,
    );
    post_keys(sender, &family.layout, &document).await
}

async fn expect_stalled(people: &[&Person]) {
    for person in people {
        let error = person.try_pull().await.unwrap_err();
        assert_eq!(error.code, SPACE_KEYS_MISSING_CODE, "{}", person.name);
    }
}

async fn expect_settled(person: &Person, epoch: i64, members: &[i64]) {
    assert_eq!(person.epoch().await, epoch, "{}", person.name);
    assert_eq!(person.active_members().await, members, "{}", person.name);
    let missing = person.adapters.state.get_value(SPACE_KEYS_MISSING).await.unwrap();
    assert_eq!(missing, None, "{}", person.name);
}

async fn stall_and_repair(delete_bad_message: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family(tmp.path()).await;
    let Family {
        ana,
        carlos,
        beto,
        clock,
        layout,
        ..
    } = &family;
    let tablet = &family.new_device_of(carlos, "carlos-tablet").await;
    tablet.pull().await;

    clock.tick();
    let bad = post_bogus_rekey(&family, beto, &[ana, carlos]).await;
    // Work queued before and during the stall, on the owner's device and on both of Carlos's.
    ana.add_asset("asset_ana", "ana.jpg").await;
    carlos.add_asset("asset_carlos", "carlos.jpg").await;
    expect_stalled(&[ana, carlos, tablet, beto]).await;
    clock.tick();
    tablet.add_asset("asset_tablet", "tablet.jpg").await;
    // Sealed with the old key: everyone else passes over it, and Carlos's device sends it again later.
    assert!(carlos.push().await > 0);
    if delete_bad_message {
        ana.runtime
            .transport
            .delete_sync_messages(layout, &[bad])
            .await
            .unwrap();
        assert!(!ana.sync_messages(layout, SyncMessageKind::Keys).await.contains(&bad));
        expect_stalled(&[ana, carlos, tablet, beto]).await;
    }

    // Ana's own upload is still queued: it does not hold up the repair.
    clock.tick();
    let repair = ana
        .writer
        .write_keys_message(&ana.context().await, &[BETO], None)
        .await
        .unwrap();
    assert_eq!(repair.keyring.keys.keys().copied().collect::<Vec<_>>(), [1, 3]);

    let honest = [ana, carlos, tablet];
    for _ in 0..3 {
        clock.tick();
        exchange(&honest).await;
    }
    for person in honest {
        expect_settled(person, 3, &[ANA, CARLOS]).await;
        for (asset, creator) in [("asset_ana", ANA), ("asset_carlos", CARLOS), ("asset_tablet", CARLOS)] {
            assert_eq!(
                person.attribution(asset),
                Some((Some(creator), None)),
                "{}: {asset}",
                person.name
            );
        }
        assert_eq!(person.skipped_ops().await, 0, "{}", person.name);
        assert_eq!(person.push().await, 0, "{}: nothing left to send", person.name);
    }
    // Later keys messages and the owner's snapshots work, and the offender learns they were removed.
    ana.writer
        .write_keys_message(&ana.context().await, &[], None)
        .await
        .unwrap();
    exchange(&honest).await;
    for person in honest {
        expect_settled(person, 4, &[ANA, CARLOS]).await;
    }
    assert!(ana.engine.maybe_snapshot(&ana.context().await, true).await.unwrap());
    assert!(beto.pull().await.space_removed);
}

#[tokio::test]
async fn everyone_converges_after_the_owner_repairs_a_bogus_keys_message() {
    stall_and_repair(false).await;
}

#[tokio::test]
async fn everyone_converges_when_the_bogus_keys_message_was_deleted_after_the_stall() {
    stall_and_repair(true).await;
}

#[tokio::test]
async fn a_repair_right_after_an_admission_does_not_split_the_space() {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family_of(tmp.path(), &[CARLOS]).await;
    let Family {
        ana,
        carlos,
        beto,
        clock,
        layout,
        ..
    } = &family;
    let desktop = &family.new_device_of(ana, "ana-desktop").await;
    desktop.pull().await;

    // The bad message gets to the channel first; Ana has not seen it when she admits Beto.
    clock.tick();
    post_bogus_rekey(&family, carlos, &[ana]).await;
    clock.tick();
    let admission = admission_op(ana, beto).await;
    ana.writer.record_ops(&ana.context().await, &[admission]).await.unwrap();
    assert_eq!(ana.push().await, 1);
    let invitation = beto.grant(layout, &family.keyring, &family.owner, clock.now());
    beto.sessions.install(&invitation).await.unwrap();
    expect_stalled(&[ana, carlos, desktop, beto]).await;
    clock.tick();
    beto.add_asset("asset_beto", "beto.jpg").await;

    // Her repair grants Beto, whom nobody else knows: the batch that admits them is below the new floor.
    ana.writer
        .write_keys_message(&ana.context().await, &[], None)
        .await
        .unwrap();
    let everyone = [beto, ana, carlos, desktop];
    for _ in 0..3 {
        clock.tick();
        exchange(&everyone).await;
    }
    for person in everyone {
        expect_settled(person, 3, &[ANA, CARLOS, BETO]).await;
        assert_eq!(
            person.attribution("asset_beto"),
            Some((Some(BETO), None)),
            "{}",
            person.name
        );
    }
}

#[tokio::test]
async fn removing_someone_just_admitted_waits_until_everyone_knows_them() {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family_of(tmp.path(), &[CARLOS]).await;
    let Family {
        ana,
        carlos,
        beto,
        clock,
        layout,
        ..
    } = &family;
    clock.tick();
    post_bogus_rekey(&family, carlos, &[ana]).await;
    clock.tick();
    let admission = admission_op(ana, beto).await;
    ana.writer.record_ops(&ana.context().await, &[admission]).await.unwrap();
    assert_eq!(ana.push().await, 1);
    let invitation = beto.grant(layout, &family.keyring, &family.owner, clock.now());
    beto.sessions.install(&invitation).await.unwrap();
    expect_stalled(&[ana, carlos, beto]).await;

    // Carlos passed over Beto's admission, so he would refuse a repair that removes them.
    let error = ana
        .writer
        .write_keys_message(&ana.context().await, &[BETO], None)
        .await
        .unwrap_err();
    assert_eq!(error.code, SPACE_SYNC_PENDING);

    // Repair first, sync, and then remove.
    ana.writer
        .write_keys_message(&ana.context().await, &[], None)
        .await
        .unwrap();
    for _ in 0..3 {
        clock.tick();
        exchange(&[beto, ana, carlos]).await;
    }
    clock.tick();
    let context = ana.context().await;
    let removal = ana.writer.remove_member_op(&context, BETO, clock.now()).await.unwrap();
    ana.writer.record_ops(&context, &[removal]).await.unwrap();
    ana.push().await;
    ana.pull().await;
    ana.writer
        .write_keys_message(&ana.context().await, &[BETO], None)
        .await
        .unwrap();
    exchange(&[ana, carlos]).await;
    for person in [ana, carlos] {
        expect_settled(person, 4, &[ANA, CARLOS]).await;
    }
    assert!(beto.pull().await.space_removed);
}
