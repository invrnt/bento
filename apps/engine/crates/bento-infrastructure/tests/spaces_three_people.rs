//! Stage 34: three people in one shared space on the fake Telegram cloud. Signed batches, the authorization table,
//! attribution, removal with a key rotation, keys messages that must be refused, owner-only snapshots, and the
//! personal space staying unsigned (architecture `shared-spaces.md` § Keys, § Who may write what, § Snapshots,
//! § Keys messages).

mod spaces_support;
mod sync_support;

use bento_application::sync::shared::SPACE_KEYS_MISSING_CODE;
use bento_domain::security::SealPurpose;
use bento_domain::space_rules::SpaceHeader;
use bento_domain::spaces::{SpaceRole, SpaceState};
use bento_domain::sync::{SyncBatch, SyncEntity, SyncMessageKind, SyncOpKind};
use bento_domain::sync_state::CURSOR;
use bento_ports::repositories::ClockPort;
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::SpaceRepositoryPort;
use serde_json::json;
use spaces_support::*;

const ALL: [i64; 3] = [ANA, CARLOS, BETO];

/// Signed envelopes carry `BSGN` inside the encryption.
const SIGNED_MAGIC: &[u8] = b"BSGN";

/// Every person pulls; each has skipped `expected` messages so far, the last one for `reason`.
async fn pull_and_expect_skip(people: &[&Person], reason: &str, expected: i64) {
    for person in people {
        person.pull().await;
        assert_eq!(person.skipped_messages().await, expected, "{} ({reason})", person.name);
        assert_eq!(
            person.last_skipped_reason().await.as_deref(),
            Some(reason),
            "{}",
            person.name
        );
    }
}

#[tokio::test]
async fn family_converges_with_attribution() {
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

    clock.tick();
    carlos.add_asset("asset_carlos", "playa.jpg").await;
    family.exchange().await;
    for person in [ana, beto] {
        assert_eq!(
            person.attribution("asset_carlos"),
            Some((Some(CARLOS), None)),
            "{}",
            person.name
        );
    }
    // Carlos's batch is signed inside the envelope.
    let last_batch = *carlos
        .sync_messages(layout, SyncMessageKind::Batch)
        .await
        .last()
        .unwrap();
    let envelope = ana.download(layout, last_batch).await;
    let plaintext = sync_support::crypto()
        .open(&family.keyring, SealPurpose::Sync, &envelope, SPACE.as_bytes())
        .unwrap();
    assert!(plaintext.starts_with(SIGNED_MAGIC));

    clock.tick();
    beto.set_trashed("asset_carlos", true).await;
    family.exchange().await;
    for person in [ana, carlos] {
        assert!(person.is_trashed("asset_carlos"), "{}", person.name);
        assert_eq!(
            person.attribution("asset_carlos").unwrap().1,
            Some(BETO),
            "{}",
            person.name
        );
    }
    assert_eq!(ana.attribution("asset_carlos"), Some((Some(CARLOS), Some(BETO))));

    clock.tick();
    ana.set_trashed("asset_carlos", false).await;
    family.exchange().await;
    for person in [carlos, beto] {
        assert!(!person.is_trashed("asset_carlos"), "{}", person.name);
        assert_eq!(person.attribution("asset_carlos").unwrap().1, None, "{}", person.name);
    }
    assert_eq!(beto.attribution("asset_carlos"), Some((Some(CARLOS), None)));

    for person in family.people() {
        assert_eq!(person.active_members().await, ALL.to_vec(), "{}", person.name);
        assert_eq!(person.skipped_messages().await, 0, "{}", person.name);
        assert_eq!(person.skipped_ops().await, 0, "{}", person.name);
    }
}

#[tokio::test]
async fn forged_signature_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family(tmp.path()).await;
    let Family {
        ana,
        carlos,
        beto,
        clock,
        layout,
        keyring,
        ..
    } = &family;
    let device = beto.device_id();
    let asset_op = |asset_id: &str| {
        raw_op(
            SyncEntity::Asset,
            asset_id,
            SyncOpKind::Upsert,
            asset_fields("falsa.jpg", clock.now()),
            &hlc(clock, &device),
            &device,
        )
    };

    // Beto claims to be Carlos, but can only sign with his own key.
    clock.tick();
    post_signed_batch(
        beto,
        layout,
        keyring,
        CARLOS,
        &beto.keys,
        vec![asset_op("asset_as_carlos")],
        false,
    )
    .await;
    for person in [ana, carlos] {
        person.pull().await;
        assert_eq!(person.skipped_messages().await, 1, "{}", person.name);
        assert_eq!(
            person.last_skipped_reason().await.as_deref(),
            Some("signature"),
            "{}",
            person.name
        );
        assert!(!person.has_asset("asset_as_carlos"), "{}", person.name);
    }

    // His own identity, with a damaged signature.
    clock.tick();
    post_signed_batch(
        beto,
        layout,
        keyring,
        BETO,
        &beto.keys,
        vec![asset_op("asset_bad_signature")],
        true,
    )
    .await;
    for person in [ana, carlos] {
        person.pull().await;
        assert_eq!(person.skipped_messages().await, 2, "{}", person.name);
        assert_eq!(
            person.last_skipped_reason().await.as_deref(),
            Some("signature"),
            "{}",
            person.name
        );
        assert!(!person.has_asset("asset_bad_signature"), "{}", person.name);
        assert_eq!(person.skipped_ops().await, 0, "{}", person.name);
    }
}

#[tokio::test]
async fn member_cannot_purge_anothers_item() {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family(tmp.path()).await;
    let Family {
        ana,
        carlos,
        beto,
        clock,
        layout,
        keyring,
        ..
    } = &family;

    clock.tick();
    carlos.add_asset("asset_carlos", "cumple.jpg").await;
    family.exchange().await;
    assert!(beto.has_asset("asset_carlos"));

    // A properly signed batch of Beto's with three ops he may not write.
    clock.tick();
    let device = beto.device_id();
    let at = hlc(clock, &device);
    let operations = vec![
        raw_op(
            SyncEntity::Asset,
            "asset_carlos",
            SyncOpKind::Purge,
            json!({}),
            &at,
            &device,
        ),
        raw_op(
            SyncEntity::Member,
            &BETO.to_string(),
            SyncOpKind::Upsert,
            json!({"role": "owner"}),
            &at,
            &device,
        ),
        raw_op(
            SyncEntity::Member,
            &CARLOS.to_string(),
            SyncOpKind::Upsert,
            json!({"name": "Carlos (hackeado)"}),
            &at,
            &device,
        ),
    ];
    post_signed_batch(beto, layout, keyring, BETO, &beto.keys, operations, false).await;
    for person in [ana, carlos] {
        person.pull().await;
        assert!(person.has_asset("asset_carlos"), "{}", person.name);
        assert_eq!(person.skipped_ops().await, 3, "{}", person.name);
        assert_eq!(person.skipped_messages().await, 0, "{}", person.name);
        assert_eq!(
            person.member(BETO).await.unwrap().role,
            SpaceRole::Member,
            "{}",
            person.name
        );
        assert_eq!(
            person.member(CARLOS).await.unwrap().name,
            "Carlos Ruiz",
            "{}",
            person.name
        );
    }

    // Its creator may purge it.
    clock.tick();
    carlos.purge("assets", "id = 'asset_carlos'");
    family.exchange().await;
    for person in family.people() {
        assert!(!person.has_asset("asset_carlos"), "{}", person.name);
    }

    // The owner may purge anybody's item.
    clock.tick();
    beto.add_asset("asset_beto", "perro.jpg").await;
    family.exchange().await;
    assert!(carlos.has_asset("asset_beto"));
    clock.tick();
    ana.purge("assets", "id = 'asset_beto'");
    family.exchange().await;
    for person in family.people() {
        assert!(!person.has_asset("asset_beto"), "{}", person.name);
    }
    for person in [ana, carlos] {
        assert_eq!(person.skipped_ops().await, 3, "{}: nothing else refused", person.name);
    }
}

#[tokio::test]
async fn removed_member_with_old_keys_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family(tmp.path()).await;
    let Family {
        ana,
        carlos,
        beto,
        clock,
        layout,
        keyring,
        ..
    } = &family;

    // The owner removes Beto: `removed_at` (flushed first, so it precedes the rotation), then the keys message.
    clock.tick();
    let context = ana.context().await;
    let removal = ana.writer.remove_member_op(&context, BETO, clock.now()).await.unwrap();
    ana.writer.record_ops(&context, &[removal]).await.unwrap();
    ana.push().await;
    ana.pull().await;
    let posted = ana
        .writer
        .write_keys_message(&ana.context().await, &[BETO], None)
        .await
        .unwrap();
    assert_eq!(posted.keyring.current_epoch, 2);

    for person in [ana, carlos] {
        let result = person.pull().await;
        assert!(!result.space_removed, "{}", person.name);
        assert_eq!(person.epoch().await, 2, "{}", person.name);
        assert_eq!(person.active_members().await, vec![ANA, CARLOS], "{}", person.name);
        assert!(
            person.member(BETO).await.unwrap().removed_at.is_some(),
            "{}",
            person.name
        );
    }
    let result = beto.pull().await;
    assert!(result.space_removed);
    assert!(beto.engine.space_removed().await.unwrap());
    assert!(beto.sessions.current(SPACE).await.unwrap().is_none());
    assert_eq!(
        beto.spaces.get(SPACE).await.unwrap().unwrap().state,
        SpaceState::Removed
    );

    // Beto still can post on Telegram here (not demoted), with the old keyring and his old member keys.
    let before = [ana.skipped_messages().await, carlos.skipped_messages().await];
    clock.tick();
    let device = beto.device_id();
    let operation = raw_op(
        SyncEntity::Asset,
        "asset_after_removal",
        SyncOpKind::Upsert,
        asset_fields("tarde.jpg", clock.now()),
        &hlc(clock, &device),
        &device,
    );
    post_signed_batch(beto, layout, keyring, BETO, &beto.keys, vec![operation], false).await;
    for (person, before) in [ana, carlos].into_iter().zip(before) {
        person.pull().await;
        assert_eq!(person.skipped_messages().await, before + 1, "{}", person.name);
        let reason = person.last_skipped_reason().await;
        assert!(
            matches!(reason.as_deref(), Some("below_epoch_floor") | Some("member_removed")),
            "{}: {reason:?}",
            person.name
        );
        assert!(!person.has_asset("asset_after_removal"), "{}", person.name);
    }

    // Ana and Carlos keep going under the new epoch.
    clock.tick();
    carlos.add_asset("asset_after", "despues.jpg").await;
    exchange(&[ana, carlos]).await;
    assert_eq!(ana.attribution("asset_after"), Some((Some(CARLOS), None)));
    let last_batch = *carlos
        .sync_messages(layout, SyncMessageKind::Batch)
        .await
        .last()
        .unwrap();
    let opened = carlos
        .crypto
        .open_signed_json(
            &carlos.context().await.keyring,
            SealPurpose::Sync,
            &carlos.download(layout, last_batch).await,
            SPACE.as_bytes(),
            None,
        )
        .unwrap();
    assert_eq!((opened.epoch, opened.user_id), (2, CARLOS));
}

#[tokio::test]
async fn keys_messages_replayed_or_reordered_are_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family(tmp.path()).await;
    let Family {
        ana,
        carlos,
        beto,
        layout,
        ..
    } = &family;

    // "Reparar acceso": a new epoch from the owner, no removal.
    let repair = ana
        .writer
        .write_keys_message(&ana.context().await, &[], None)
        .await
        .unwrap();
    family.exchange().await;
    for person in family.people() {
        assert_eq!(person.epoch().await, 2, "{}", person.name);
    }

    let everybody_pulls = family.people();
    let mut expected = 0;

    // The same document posted again: its epoch is no longer current + 1.
    let original = ana.download(layout, repair.message_id).await;
    post_keys(ana, layout, &original).await;
    expected += 1;
    pull_and_expect_skip(&everybody_pulls, "epoch", expected).await;

    // A member (with a valid re-key of their own) cannot remove anybody.
    let vault = sync_support::crypto();
    let next = vault.rotate_keyring(&repair.keyring).unwrap();
    assert_eq!(next.current_epoch, 3);
    let rekey = rekey_for(CARLOS, &carlos.crypto.generate_member_keys(2));
    let grantees = [(ANA, 1, ana.box_pub()), (CARLOS, 2, rekey.box_pub.clone())];
    post_keys(
        carlos,
        layout,
        &keys_document(CARLOS, &carlos.keys, &next, Some(&rekey), &[BETO], &grantees),
    )
    .await;
    expected += 1;
    pull_and_expect_skip(&everybody_pulls, "removal", expected).await;

    for person in family.people() {
        assert_eq!(person.epoch().await, 2, "{}", person.name);
        assert_eq!(person.active_members().await, ALL.to_vec(), "{}", person.name);
        assert_eq!(person.member(CARLOS).await.unwrap().key_version, 1, "{}", person.name);
    }

    // A properly signed owner message that skips an epoch (current + 2).
    let skipping = vault
        .rotate_keyring(&vault.rotate_keyring(&repair.keyring).unwrap())
        .unwrap();
    assert_eq!(skipping.current_epoch, 4);
    let everybody = [
        (ANA, 1, ana.box_pub()),
        (CARLOS, 1, carlos.box_pub()),
        (BETO, 1, beto.box_pub()),
    ];
    post_keys(
        ana,
        layout,
        &keys_document(ANA, &ana.keys, &skipping, None, &[], &everybody),
    )
    .await;
    expected += 1;
    for person in family.people() {
        // One before it must be gone from the channel (S35-R1), and there is no owner's snapshot to go on from.
        assert_eq!(person.try_pull().await.unwrap_err().code, SPACE_KEYS_MISSING_CODE);
        assert_eq!(person.skipped_messages().await, expected, "{}", person.name);
        assert_eq!(person.last_skipped_reason().await.as_deref(), Some("epoch"));
        assert_eq!(person.epoch().await, 2, "{}", person.name);
    }
}

#[tokio::test]
async fn only_the_owner_snapshots_and_a_new_device_bootstraps() {
    let tmp = tempfile::tempdir().unwrap();
    let family = setup_family(tmp.path()).await;
    let Family {
        ana,
        carlos,
        clock,
        layout,
        ..
    } = &family;

    clock.tick();
    carlos.add_asset("asset_carlos", "montaña.jpg").await;
    family.exchange().await;

    carlos.sync().await;
    assert!(
        !carlos
            .engine
            .maybe_snapshot(&carlos.context().await, true)
            .await
            .unwrap()
    );
    assert!(carlos.sync_messages(layout, SyncMessageKind::Snapshot).await.is_empty());

    ana.sync().await;
    assert!(ana.engine.maybe_snapshot(&ana.context().await, true).await.unwrap());
    let snapshot_id = *ana
        .sync_messages(layout, SyncMessageKind::Snapshot)
        .await
        .last()
        .expect("a snapshot");
    let header_text = ana
        .runtime
        .transport
        .read_header_text(layout)
        .await
        .unwrap()
        .expect("a pinned space header");
    let header = SpaceHeader::parse(&header_text).unwrap();
    assert_eq!((header.owner_user_id, header.owner_key_version), (ANA, 1));
    let pointer = header.snapshot.clone().expect("the header points at the snapshot");
    assert_eq!(pointer.message_id, snapshot_id);
    let snapshot = ana.download(layout, snapshot_id).await;
    let opened = ana
        .crypto
        .open_signed_json(
            &family.keyring,
            SealPurpose::Snapshot,
            &snapshot,
            SPACE.as_bytes(),
            None,
        )
        .unwrap();
    assert_eq!(opened.user_id, ANA);

    // A new device of Carlos (same member keys) bootstraps from the owner's snapshot during attach.
    let laptop = family.new_device_of(carlos, "carlos-laptop").await;
    laptop.prepare().await;
    assert_eq!(laptop.state_int(CURSOR).await, pointer.covers_through_message_id);
    assert_eq!(laptop.attribution("asset_carlos"), Some((Some(CARLOS), None)));
    assert_eq!(laptop.active_members().await, ALL.to_vec());
    laptop.pull().await;
    assert_eq!(laptop.skipped_messages().await, 0);

    // And it writes like any device of Carlos.
    clock.tick();
    laptop.add_asset("asset_laptop", "portatil.jpg").await;
    exchange(&[&laptop, ana]).await;
    assert_eq!(ana.attribution("asset_laptop"), Some((Some(CARLOS), None)));
}

#[tokio::test]
async fn personal_space_stays_unsigned() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = sync_support::SyncClock::new();
    let (first, second) = sync_support::make_pair(tmp.path(), &clock).await;

    clock.tick();
    first.add_asset("asset_personal", "casa.jpg").await;
    sync_support::exchange(&[&first, &second]).await;
    assert!(
        sync_support::synced_state(&second.db)
            .assets
            .contains_key("asset_personal")
    );

    let layout = first.vault.layout().unwrap();
    let keyring = first.vault.keyring().unwrap();
    let batches = sync_support::sync_message_ids(&first, SyncMessageKind::Batch).await;
    assert!(!batches.is_empty());
    let vault = sync_support::crypto();
    let aad = layout.vault_id.as_bytes();
    for message_id in batches {
        let envelope = first
            .runtime
            .transport
            .download_sync_document(&layout, message_id, None)
            .await
            .unwrap();
        let plaintext = vault.open(&keyring, SealPurpose::Sync, &envelope, aad).unwrap();
        assert!(!plaintext.starts_with(SIGNED_MAGIC), "batch {message_id} is unsigned");
        let payload = vault
            .open_json(&keyring, SealPurpose::Sync, &envelope, aad, None)
            .unwrap();
        SyncBatch::from_dict(&payload).unwrap();
    }
}
