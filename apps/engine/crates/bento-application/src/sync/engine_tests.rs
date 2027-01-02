//! `SyncEngine` with in-memory ports (no SQLite, no Telegram):
//! attach and bootstrap, flush (hold rule, pacing, budget, failures), pull (HLC order, idempotency, bounded clocks,
//! malformed and edited messages, epoch floors, keys grants and removal), clock skew, and snapshots.
//!
//! `an_op_with_a_malformed_clock_is_skipped_alone` is ignored: it documents a known contract gap, not current
//! behaviour.

use std::sync::atomic::Ordering;

use chrono::Duration;
use serde_json::{Value, json};

use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::TELEGRAM_NETWORK;
use bento_domain::security::{DeviceIdentity, SealPurpose, VaultKeyring};
use bento_domain::sync::{MAX_CLOCK_SKEW_MS, SyncBatch, SyncEntity, SyncMessageKind};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{
    BOOTSTRAP, CAPTURE, CLOCK_SKEW, CURSOR, DEVICE_REMOVED, EPOCH_FLOOR, INITIAL_PUBLISH, LAST_PULL_AT, LAST_PUSH_AT,
    LAST_SKIPPED, LAST_SNAPSHOT_AT, LATER_FIELDS_READ, OPS_SINCE_SNAPSHOT, OWN_BATCHES, SKIPPED_MESSAGES, SKIPPED_OPS,
    SNAPSHOT_REQUESTED_AT,
};
use bento_domain::vault::SnapshotPointer;
use bento_ports::device::new_device;
use bento_ports::security::VaultCryptoPort;
use bento_ports::sync::{AssetHoldState, PurgedEntry};
use bento_ports::vault::VaultSessionPort;

use super::*;
use crate::sync::envelope::envelope_epoch;
use crate::sync::keys::build_keys_message;
use crate::sync::snapshot::{SnapshotPayloadInput, parse_snapshot, snapshot_payload};
use crate::sync::state::format_timestamp;
use crate::sync::test_support::{
    AddOptions, EngineWorld, FakeCrypto, PEER, PeerBatch, VAULT_ID, WorldOptions, entity_state, hlc_at, json_text,
    make_header, ops_of, purge, seal_batch_payload, start, start_ms, upsert, upsert_of,
};

const AAD: &[u8] = VAULT_ID.as_bytes();

fn world() -> EngineWorld {
    EngineWorld::new(WorldOptions::default())
}

fn world_with(policy: SyncPolicy) -> EngineWorld {
    EngineWorld::new(WorldOptions {
        policy: Some(policy),
        ..WorldOptions::default()
    })
}

fn iso(value: DateTime<Utc>) -> String {
    format_timestamp(value)
}

fn hlc(counter: i64) -> String {
    hlc_at(start_ms(), counter, PEER)
}

fn crypto() -> FakeCrypto {
    FakeCrypto::new()
}

fn posted_batch(world: &EngineWorld, index: Option<usize>, keyring: Option<&VaultKeyring>) -> SyncBatch {
    let posted = world.transport.posted();
    let (kind, envelope) = &posted[index.unwrap_or(posted.len() - 1)];
    assert_eq!(*kind, SyncMessageKind::Batch);
    let payload = crypto()
        .open_json(
            keyring.unwrap_or(&world.keyring),
            SealPurpose::Sync,
            envelope,
            AAD,
            None,
        )
        .unwrap();
    SyncBatch::from_dict(&payload).unwrap()
}

fn register(world: &EngineWorld, identity: &DeviceIdentity) {
    world.devices.put(Device::new(
        &identity.device_id,
        "Laptop",
        DevicePlatform::Linux,
        b64url_encode(&identity.public_key),
        start(),
    ));
}

fn skipped(world: &EngineWorld) -> (i64, String, String) {
    let skipped = world.stored_json(LAST_SKIPPED).expect("last skipped");
    (
        skipped["message_id"].as_i64().unwrap(),
        skipped["kind"].as_str().unwrap().to_string(),
        skipped["reason"].as_str().unwrap().to_string(),
    )
}

fn peer(device: Option<&str>, keyring: Option<&VaultKeyring>, message: AddOptions) -> PeerBatch {
    PeerBatch {
        device: device.map(str::to_string),
        keyring: keyring.cloned(),
        message,
    }
}

// Attach, initial publish, bootstrap

#[tokio::test]
async fn prepare_enables_capture_publishes_once_and_bootstraps_until_the_first_pull_reaches_the_tip() {
    let world = world();
    world.publisher.count.store(3, Ordering::SeqCst);
    let context = world.context().await;
    world.engine.prepare(context.clone()).await.unwrap();
    world.engine.prepare(context.clone()).await.unwrap();
    assert_eq!(world.publisher.calls(), 1);
    assert_eq!(
        world.stored_json(CAPTURE),
        Some(json!({"vault_id": VAULT_ID, "device_id": world.device_id()}))
    );
    assert_eq!(world.value(INITIAL_PUBLISH).as_deref(), Some(VAULT_ID));
    assert_eq!(world.value(CURSOR).as_deref(), Some("0"));
    assert_eq!(world.value(LAST_SNAPSHOT_AT), Some(iso(start())));
    assert_eq!(world.stored_json(BOOTSTRAP), Some(json!({"done": 0, "total": 0})));

    world.engine.pull(context).await.unwrap();
    assert_eq!(world.value(BOOTSTRAP), None);
    assert_eq!(world.value(LAST_PULL_AT), Some(iso(start())));
}

#[tokio::test]
async fn attaching_to_another_vault_resets_vault_state_and_drops_the_old_outbox() {
    let world = world();
    world.state.put(
        CAPTURE,
        &json_text(&json!({"vault_id": "vlt_old", "device_id": world.device_id()})),
    );
    world.state.put(INITIAL_PUBLISH, "vlt_old");
    world.state.put(CURSOR, "42");
    world.state.put(SKIPPED_MESSAGES, "3");
    world.state.put(OWN_BATCHES, "[40]");
    world.outbox.add(upsert("fld_old", &hlc(0)), None);

    world.engine.prepare(world.context().await).await.unwrap();

    assert!(world.outbox.cleared() == 1 && world.outbox.is_empty());
    assert!(world.value(SKIPPED_MESSAGES).is_none() && world.value(OWN_BATCHES).is_none());
    assert!(world.value(INITIAL_PUBLISH).as_deref() == Some(VAULT_ID) && world.publisher.calls() == 1);
    assert_eq!(world.value(CURSOR).as_deref(), Some("0"));
    assert_eq!(
        world.stored_json(CAPTURE),
        Some(json!({"vault_id": VAULT_ID, "device_id": world.device_id()}))
    );
}

#[tokio::test]
async fn a_new_device_identity_on_the_same_vault_keeps_the_vault_state() {
    let world = world();
    world.state.put(
        CAPTURE,
        &json_text(&json!({"vault_id": VAULT_ID, "device_id": "dev_previous"})),
    );
    world.state.put(INITIAL_PUBLISH, VAULT_ID);
    world.state.put(CURSOR, "5");
    world.outbox.add(upsert("fld_kept", &hlc(0)), None);

    world.engine.prepare(world.context().await).await.unwrap();

    assert!(world.outbox.cleared() == 0 && world.outbox.seqs().len() == 1);
    assert_eq!(world.publisher.calls(), 0);
    assert_eq!(world.value(CURSOR).as_deref(), Some("5"));
    assert_eq!(
        world.stored_json(CAPTURE),
        Some(json!({"vault_id": VAULT_ID, "device_id": world.device_id()}))
    );
}

fn snapshot_document(keyring: &VaultKeyring, vault_id: &str, covers: i64) -> Vec<u8> {
    let ok = hlc_at(start_ms() - 1_000, 0, PEER);
    let future = hlc_at(start_ms() + MAX_CLOCK_SKEW_MS + 1_000, 0, PEER);
    let states = vec![entity_state(
        "fld_1",
        json!({"name": "A", "parent_id": null}),
        &[("name", &ok), ("parent_id", &future)],
    )];
    let purged: Vec<PurgedEntry> = vec![
        ("asset".into(), "asset_old".into(), ok.clone()),
        ("asset".into(), "asset_future".into(), future.clone()),
    ];
    let payload = snapshot_payload(&SnapshotPayloadInput {
        snapshot_id: "snap_1",
        device_id: PEER,
        vault_id,
        covers_through_message_id: covers,
        created_at: start(),
        states: &states,
        secret_states: &[],
        purged: &purged,
        attribution: &[],
    });
    crypto()
        .seal_json(keyring, SealPurpose::Snapshot, &payload, AAD)
        .unwrap()
}

fn without_header() -> EngineWorld {
    EngineWorld::new(WorldOptions {
        without_header: true,
        ..WorldOptions::default()
    })
}

#[tokio::test]
async fn bootstrap_applies_the_header_snapshot_drops_clocks_ahead_and_starts_at_its_coverage() {
    let world = without_header();
    let document = snapshot_document(&world.keyring, VAULT_ID, 7);
    let snapshot_id = world
        .transport
        .add_document(SyncMessageKind::Snapshot, document.clone(), AddOptions::default());
    let pointer = SnapshotPointer {
        message_id: snapshot_id,
        covers_through_message_id: 9,
        created_at: start(),
        sha256: Some(digest(&document)),
    };
    world.publish_header(&make_header(&world.keyring, Some(pointer)));

    world.engine.prepare(world.context().await).await.unwrap();

    let snapshots = world.applier.snapshots();
    assert_eq!(snapshots.len(), 1);
    let (states, purged, source) = &snapshots[0];
    assert_eq!(source.as_deref(), Some(PEER));
    let ok = hlc_at(start_ms() - 1_000, 0, PEER);
    let seen: Vec<(String, Value, Vec<(String, String)>)> = states
        .iter()
        .map(|state| {
            (
                state.entity_id.clone(),
                Value::Object(state.fields.clone()),
                state
                    .clocks
                    .iter()
                    .map(|(name, clock)| (name.clone(), clock.clone()))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![(
            "fld_1".to_string(),
            json!({"name": "A"}),
            vec![("name".to_string(), ok.clone())]
        )]
    );
    assert_eq!(purged, &vec![("asset".to_string(), "asset_old".to_string(), ok)]);
    assert_eq!(world.value(SKIPPED_OPS).as_deref(), Some("2"));
    // The pointer and the snapshot disagree: the lower coverage wins, and the floor follows it.
    assert_eq!(world.value(CURSOR).as_deref(), Some("7"));
    assert_eq!(
        world.stored_json(EPOCH_FLOOR),
        Some(json!({"epoch": 1, "message_id": 7}))
    );
    assert_eq!(world.stored_json(BOOTSTRAP), Some(json!({"done": 1, "total": 1})));
    assert_eq!(world.value(LAST_SNAPSHOT_AT), Some(iso(start())));
}

#[tokio::test]
async fn an_untrusted_snapshot_is_skipped_once_and_the_device_replays_the_channel() {
    for (case, reason) in [
        ("no_digest", "snapshot_sha256_missing"),
        ("wrong_digest", "snapshot_sha256"),
        ("other_vault", "snapshot"),
    ] {
        let world = without_header();
        let vault_id = if case == "other_vault" { "vlt_other" } else { VAULT_ID };
        let document = snapshot_document(&world.keyring, vault_id, 7);
        let snapshot_id =
            world
                .transport
                .add_document(SyncMessageKind::Snapshot, document.clone(), AddOptions::default());
        let sha = match case {
            "no_digest" => None,
            "wrong_digest" => Some("A".repeat(43)),
            _ => Some(digest(&document)),
        };
        let pointer = SnapshotPointer {
            message_id: snapshot_id,
            covers_through_message_id: 9,
            created_at: start(),
            sha256: sha,
        };
        world.publish_header(&make_header(&world.keyring, Some(pointer)));

        world.engine.prepare(world.context().await).await.unwrap();

        assert!(world.applier.snapshots().is_empty(), "{case}");
        assert_eq!(world.value(CURSOR).as_deref(), Some("0"), "{case}");
        assert_eq!(world.value(EPOCH_FLOOR), None, "{case}");
        assert_eq!(world.value(SKIPPED_MESSAGES).as_deref(), Some("1"), "{case}");
        assert_eq!(
            skipped(&world),
            (snapshot_id, "snapshot".to_string(), reason.to_string()),
            "{case}"
        );
        if case == "no_digest" {
            assert!(world.transport.downloads().is_empty());
        }
    }
}

// Flush

#[tokio::test]
async fn flush_is_due_by_age_count_or_size() {
    let world = world();
    assert!(!world.engine.flush_due().await.unwrap());
    world.outbox.add(upsert("fld_1", &hlc(0)), None);
    assert!(!world.engine.flush_due().await.unwrap());
    world.clock.advance(3.0);
    assert!(world.engine.flush_due().await.unwrap());

    let by_count = world_with(SyncPolicy {
        max_batch_ops: 2,
        ..SyncPolicy::default()
    });
    by_count.outbox.add(upsert("fld_1", &hlc(0)), None);
    by_count.outbox.add(upsert("fld_2", &hlc(0)), None);
    assert!(by_count.engine.flush_due().await.unwrap());

    let by_size = world_with(SyncPolicy {
        max_batch_bytes: 64,
        ..SyncPolicy::default()
    });
    by_size.outbox.add(upsert("fld_1", &hlc(0)), Some(64));
    assert!(by_size.engine.flush_due().await.unwrap());
}

#[tokio::test]
async fn flush_seals_one_batch_and_removes_outbox_rows_only_after_telegram_confirms() {
    let world = world();
    let first = upsert_of(
        SyncEntity::Folder,
        "fld_1",
        &hlc_at(start_ms(), 0, "dev_x"),
        json!({"name": "fld_1"}),
        "dev_x",
    );
    let second = upsert_of(
        SyncEntity::Folder,
        "fld_2",
        &hlc_at(start_ms(), 1, "dev_x"),
        json!({"name": "fld_2"}),
        "dev_x",
    );
    world.outbox.add(first.clone(), None);
    world.outbox.add(second.clone(), None);

    let context = world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.engine.flush(&context, false, None).await.unwrap(), 0); // not due yet
    world.transport.fail_next_posts(1);
    let error = world.engine.flush(&context, true, None).await.unwrap_err();
    assert_eq!(error.code, TELEGRAM_NETWORK);
    assert!(world.outbox.seqs() == vec![1, 2] && world.value(OWN_BATCHES).is_none());

    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 2);

    let batch = posted_batch(&world, None, None);
    assert_eq!(batch.device_id, world.device_id());
    assert_eq!(batch.ops, vec![first, second]);
    assert!(world.outbox.is_empty());
    let own = world.stored_json(OWN_BATCHES).unwrap();
    let own = own.as_array().unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(
        world.transport.message(own[0].as_i64().unwrap()).reference.kind,
        SyncMessageKind::Batch
    );
    assert_eq!(world.value(OPS_SINCE_SNAPSHOT).as_deref(), Some("2"));
    assert_eq!(world.value(LAST_PUSH_AT), Some(iso(start())));
}

#[tokio::test]
async fn own_batches_are_pulled_without_being_applied_and_leave_the_own_list() {
    let world = world();
    world.outbox.add(upsert("fld_1", &hlc(0)), None);

    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.engine.flush(&context, true, None).await.unwrap();
    world.engine.pull(context).await.unwrap();

    let posted = world.transport.posted();
    assert_eq!(posted.len(), 1);
    assert!(world.applier.batches().is_empty());
    assert!(
        !world.crypto.opened().contains(&posted[0].1),
        "own batches are never decrypted"
    );
    assert_eq!(world.stored_json(OWN_BATCHES), Some(json!([])));
    assert_eq!(world.value(CURSOR), Some(world.transport.max_message_id().to_string()));
}

#[tokio::test]
async fn held_ops_wait_for_the_remote_original_and_follow_its_blob_op() {
    let world = world();
    world.holds.set("asset_l", AssetHoldState::Local);
    world.outbox.add(
        upsert_of(
            SyncEntity::Asset,
            "asset_l",
            &hlc(0),
            json!({"filename": "a.jpg"}),
            PEER,
        ),
        None,
    );
    world.outbox.add(
        upsert_of(
            SyncEntity::Asset,
            "asset_gone",
            &hlc(0),
            json!({"filename": "b.jpg"}),
            PEER,
        ),
        None,
    );
    world.outbox.add(upsert("fld_1", &hlc(0)), None);

    let context = world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);
    let ids: Vec<String> = posted_batch(&world, None, None)
        .ops
        .into_iter()
        .map(|op| op.entity_id)
        .collect();
    assert_eq!(ids, vec!["fld_1"]);
    // The asset is held, the op of a purged asset is dropped.
    assert_eq!(world.outbox.seqs(), vec![1]);
    assert!(!world.engine.flush_due().await.unwrap());
    world.monotonic.add(world.engine.policy().held_recheck_seconds);
    assert!(world.engine.flush_due().await.unwrap());

    world.holds.set("asset_l", AssetHoldState::Remote);
    world.outbox.add(
        upsert_of(
            SyncEntity::Blob,
            "blob_l",
            &hlc(1),
            json!({"asset_id": "asset_l", "kind": "original"}),
            PEER,
        ),
        None,
    );
    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 2);

    let ids: Vec<String> = posted_batch(&world, None, None)
        .ops
        .into_iter()
        .map(|op| op.entity_id)
        .collect();
    assert_eq!(ids, vec!["blob_l", "asset_l"]);
    assert!(world.outbox.is_empty());
}

#[tokio::test]
async fn purges_are_never_held() {
    let world = world();
    world.holds.set("asset_l", AssetHoldState::Local);
    world.outbox.add(purge(SyncEntity::Asset, "asset_l", &hlc(0)), None);

    let context = world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);

    let ids: Vec<String> = posted_batch(&world, None, None)
        .ops
        .into_iter()
        .map(|op| op.entity_id)
        .collect();
    assert_eq!(ids, vec!["asset_l"]);
}

#[tokio::test]
async fn oversized_ops_are_dropped_unpublished() {
    let world = world();
    world.outbox.add(upsert("fld_huge", &hlc(0)), Some(5 * MIB));

    let context = world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 0);

    assert!(world.transport.posted().is_empty() && world.outbox.is_empty());
}

#[tokio::test]
async fn posts_share_the_channel_budget_through_the_injected_sleep() {
    let world = world_with(SyncPolicy {
        max_batch_ops: 1,
        post_interval_seconds: 2.0,
        ..SyncPolicy::default()
    });
    world.outbox.add(upsert("fld_1", &hlc(0)), None);
    world.outbox.add(upsert("fld_2", &hlc(1)), None);

    let context = world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 2);

    assert_eq!(*world.monotonic.sleeps.lock(), vec![2.0]);
    assert_eq!(world.transport.posted().len(), 2);
}

#[tokio::test]
async fn a_flush_budget_stops_after_the_round_that_crosses_it_and_the_rest_stays_due() {
    let world = world_with(SyncPolicy {
        max_batch_ops: 1,
        post_interval_seconds: 2.0,
        ..SyncPolicy::default()
    });
    for index in 0..3 {
        world.outbox.add(upsert(&format!("fld_{index}"), &hlc(index)), None);
    }

    let context = world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.engine.flush(&context, true, Some(1.0)).await.unwrap(), 2);
    assert_eq!(world.outbox.seqs(), vec![3]);
    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);

    assert!(world.outbox.is_empty());
}

#[tokio::test]
async fn a_rotation_by_another_process_is_never_sealed_over_with_the_old_epoch() {
    let world = world();
    world.outbox.add(upsert("fld_1", &hlc(0)), None);

    let stale = world.engine.prepare(world.context().await).await.unwrap();
    world
        .vault
        .update_keyring(&crypto().rotate_keyring(&world.keyring).unwrap())
        .await
        .unwrap();
    assert_eq!(world.engine.flush(&stale, true, None).await.unwrap(), 1);

    let posted = world.transport.posted();
    assert_eq!(envelope_epoch(&posted.last().unwrap().1), Some(2));
}

// Pull

#[tokio::test]
async fn pull_applies_ops_in_hlc_order_with_sender_and_date_and_ignores_redelivered_batches() {
    let world = world();
    let context = world.engine.prepare(world.context().await).await.unwrap();
    let document = crate::sync::test_support::sealed_batch(
        &world.keyring,
        vec![
            upsert("fld_b", &hlc_at(start_ms(), 0, "dev_b")),
            upsert("fld_a", &hlc_at(start_ms(), 0, "dev_a")),
            upsert("fld_z", &hlc_at(start_ms() - 1, 5, "dev_z")),
        ],
        PEER,
    );
    let first = world
        .transport
        .add_document(SyncMessageKind::Batch, document.clone(), AddOptions::default());
    let (_, result) = world.engine.pull(context.clone()).await.unwrap();
    assert_eq!((result.applied_batches, result.applied_fields), (1, 3));
    let batches = world.applier.batches();
    assert_eq!(batches.len(), 1);
    let ids: Vec<&str> = batches[0].operations.iter().map(|op| op.entity_id.as_str()).collect();
    assert_eq!(ids, vec!["fld_z", "fld_a", "fld_b"]);
    assert_eq!(
        (batches[0].message_id, batches[0].sender.as_deref(), batches[0].sent_at),
        (first, Some(PEER), Some(start()))
    );
    assert_eq!(world.value(OPS_SINCE_SNAPSHOT).as_deref(), Some("3"));

    // The same batch again (a re-post or a replay after a crash) changes nothing but the cursor.
    let again = world
        .transport
        .add_document(SyncMessageKind::Batch, document, AddOptions::default());
    let (_, result) = world.engine.pull(context.clone()).await.unwrap();
    assert_eq!((result.messages, result.applied_batches), (1, 0));
    assert_eq!(world.applier.batches().len(), 1);
    assert_eq!(world.value(CURSOR), Some(again.to_string()));

    let (_, result) = world.engine.pull(context).await.unwrap();
    assert_eq!(result.messages, 0);
}

#[tokio::test]
async fn pull_pages_through_the_channel() {
    let world = world_with(SyncPolicy {
        list_page_size: 2,
        ..SyncPolicy::default()
    });
    let context = world.engine.prepare(world.context().await).await.unwrap();
    for index in 0..5 {
        world.post_peer_batch(vec![upsert(&format!("fld_{index}"), &hlc(index))], PeerBatch::default());
    }
    let (_, result) = world.engine.pull(context).await.unwrap();
    assert_eq!(result.applied_batches, 5);

    let expected: Vec<String> = (0..5).map(|index| format!("fld_{index}")).collect();
    assert_eq!(ops_of(&world.applier.batches()), expected);
    assert_eq!(world.value(CURSOR), Some(world.transport.max_message_id().to_string()));
}

#[tokio::test]
async fn remote_clocks_are_bounded_by_the_message_date_and_the_local_clock() {
    let world = world();
    let limit = start_ms() + MAX_CLOCK_SKEW_MS;
    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.post_peer_batch(
        vec![
            upsert("fld_edge", &hlc_at(limit, 0, PEER)),
            upsert("fld_ahead", &hlc_at(limit + 1, 0, PEER)),
        ],
        PeerBatch::default(),
    );
    // Dated 10 minutes ago: an op stamped "now" claims a time 5 minutes past its own message.
    world.post_peer_batch(
        vec![upsert("fld_late", &hlc(0))],
        peer(
            None,
            None,
            AddOptions {
                created_at: Some(start() - Duration::minutes(10)),
                ..AddOptions::default()
            },
        ),
    );
    world.engine.pull(context).await.unwrap();

    assert_eq!(ops_of(&world.applier.batches()), vec!["fld_edge"]);
    assert_eq!(world.value(SKIPPED_OPS).as_deref(), Some("2"));
    assert_eq!(world.value(SKIPPED_MESSAGES), None);
}

fn bad_message(world: &EngineWorld, case: &str) -> (i64, &'static str, &'static str) {
    let op = upsert("fld_bad", &hlc(0));
    let transport = &world.transport;
    match case {
        "edited_batch" => (
            world.post_peer_batch(
                vec![op],
                peer(
                    None,
                    None,
                    AddOptions {
                        edited: true,
                        ..AddOptions::default()
                    },
                ),
            ),
            "batch",
            "edited",
        ),
        "listed_too_large" => (
            world.post_peer_batch(
                vec![op],
                peer(
                    None,
                    None,
                    AddOptions {
                        size_bytes: Some(5_000),
                        ..AddOptions::default()
                    },
                ),
            ),
            "batch",
            "too_large",
        ),
        "larger_than_listed" => (
            transport.add_document(
                SyncMessageKind::Batch,
                vec![b'x'; 5_000],
                AddOptions {
                    size_bytes: Some(10),
                    ..AddOptions::default()
                },
            ),
            "batch",
            "too_large",
        ),
        "not_an_envelope" => (
            transport.add_document(SyncMessageKind::Batch, b"garbage".to_vec(), AddOptions::default()),
            "batch",
            "envelope",
        ),
        "foreign_key" => {
            let foreign = crypto().generate_keyring(VAULT_ID).unwrap();
            (
                world.post_peer_batch(vec![op], peer(None, Some(&foreign), AddOptions::default())),
                "batch",
                "envelope",
            )
        }
        "not_a_batch" => {
            let document = seal_batch_payload(&world.keyring, &json!({"bento": "nope"}));
            (
                transport.add_document(SyncMessageKind::Batch, document, AddOptions::default()),
                "batch",
                "validation_failed",
            )
        }
        "malformed_entity" => {
            // Unknown fields and entity kinds are dropped (forward compatibility); a malformed entity still
            // invalidates the batch.
            let mut payload = Value::Object(
                SyncBatch {
                    batch_id: "b".into(),
                    device_id: PEER.into(),
                    ops: vec![op],
                }
                .to_dict(),
            );
            payload["ops"][0]["entity"] = json!(7);
            let document = seal_batch_payload(&world.keyring, &payload);
            (
                transport.add_document(SyncMessageKind::Batch, document, AddOptions::default()),
                "batch",
                "validation_failed",
            )
        }
        "garbage_keys" => (
            transport.add_document(SyncMessageKind::Keys, b"{}".to_vec(), AddOptions::default()),
            "keys",
            "invalid_keys",
        ),
        "edited_header" => {
            let header_id = transport.add_text(
                SyncMessageKind::Header,
                &make_header(&world.keyring, None).to_json(),
                true,
            );
            (header_id, "header", "edited")
        }
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn invalid_messages_are_counted_and_passed_over_without_stopping_the_cursor() {
    for case in [
        "edited_batch",
        "listed_too_large",
        "larger_than_listed",
        "not_an_envelope",
        "foreign_key",
        "not_a_batch",
        "malformed_entity",
        "garbage_keys",
        "edited_header",
    ] {
        let world = world_with(SyncPolicy {
            max_batch_document_bytes: 4_096,
            ..SyncPolicy::default()
        });
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let (message_id, kind, reason) = bad_message(&world, case);
        let good = world.post_peer_batch(vec![upsert("fld_ok", &hlc(0))], PeerBatch::default());
        world.engine.pull(context).await.unwrap();
        assert_eq!(world.value(SKIPPED_MESSAGES).as_deref(), Some("1"), "{case}");
        assert_eq!(
            skipped(&world),
            (message_id, kind.to_string(), reason.to_string()),
            "{case}"
        );
        assert_eq!(world.value(CURSOR), Some(good.to_string()), "{case}");
        if matches!(case, "edited_batch" | "listed_too_large" | "larger_than_listed") {
            assert!(!world.transport.downloads().contains(&message_id), "{case}");
        }
        assert_eq!(ops_of(&world.applier.batches()), vec!["fld_ok"], "{case}");
    }
}

#[tokio::test]
async fn snapshot_and_pairing_messages_are_passed_over_silently() {
    let world = world();
    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.transport.add_document(
        SyncMessageKind::Snapshot,
        b"not read by the pull".to_vec(),
        AddOptions::default(),
    );
    let last = world
        .transport
        .add_text(SyncMessageKind::Pairing, r#"{"bento": "pair_request"}"#, false);
    world.engine.pull(context).await.unwrap();
    assert_eq!(world.value(CURSOR), Some(last.to_string()));

    assert!(world.transport.downloads().is_empty());
    assert_eq!(world.value(SKIPPED_MESSAGES), None);
}

#[tokio::test]
async fn batches_sealed_below_the_epoch_floor_are_rejected_from_their_prefix() {
    let old = crypto().generate_keyring(VAULT_ID).unwrap();
    let rotated = crypto().rotate_keyring(&old).unwrap();
    let world = EngineWorld::new(WorldOptions {
        keyring: Some(rotated.clone()),
        without_header: true,
        ..WorldOptions::default()
    });

    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.post_peer_batch(
        vec![upsert("fld_before", &hlc(0))],
        peer(None, Some(&old), AddOptions::default()),
    );
    let header = world.publish_header(&make_header(&rotated, None));
    let stale = world.post_peer_batch(
        vec![upsert("fld_stale", &hlc(1))],
        peer(None, Some(&old), AddOptions::default()),
    );
    world.post_peer_batch(vec![upsert("fld_current", &hlc(2))], PeerBatch::default());
    world.engine.pull(context).await.unwrap();
    assert_eq!(
        world.stored_json(EPOCH_FLOOR),
        Some(json!({"epoch": 2, "message_id": header}))
    );
    let (message_id, _, reason) = skipped(&world);
    assert_eq!((message_id, reason.as_str()), (stale, "below_epoch_floor"));
    let stale_document = world.transport.message(stale).document.unwrap();
    assert!(!world.crypto.opened().contains(&stale_document));

    assert_eq!(ops_of(&world.applier.batches()), vec!["fld_before", "fld_current"]);
}

#[tokio::test]
async fn own_batches_below_the_floor_are_queued_again_and_unlisted_own_batches_are_not_applied() {
    let old = crypto().generate_keyring(VAULT_ID).unwrap();
    let rotated = crypto().rotate_keyring(&old).unwrap();
    let world = EngineWorld::new(WorldOptions {
        keyring: Some(rotated.clone()),
        without_header: true,
        ..WorldOptions::default()
    });
    let requeued = upsert_of(
        SyncEntity::Folder,
        "fld_mine",
        &hlc_at(start_ms(), 0, "dev_x"),
        json!({"name": "fld_mine"}),
        "dev_x",
    );
    let me = world.device_id();

    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.publish_header(&make_header(&rotated, None));
    let own = world.post_peer_batch(
        vec![requeued.clone()],
        peer(Some(&me), Some(&old), AddOptions::default()),
    );
    world.post_peer_batch(
        vec![upsert("fld_echo", &hlc(1))],
        peer(Some(&me), None, AddOptions::default()),
    );
    world.state.put(OWN_BATCHES, &json_text(&json!([own])));
    world.engine.pull(context).await.unwrap();

    assert_eq!(world.outbox.recorded(), vec![requeued]);
    assert!(world.applier.batches().is_empty());
    assert_eq!(world.stored_json(OWN_BATCHES), Some(json!([])));
    assert_eq!(world.value(SKIPPED_MESSAGES), None);
}

#[tokio::test]
async fn headers_raise_the_floor_and_reset_the_snapshot_counter_only_when_valid_newer_and_not_in_the_future() {
    let world = world();
    let pointer = |created_at: DateTime<Utc>| SnapshotPointer {
        message_id: 999,
        covers_through_message_id: 0,
        created_at,
        sha256: Some("A".repeat(43)),
    };

    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.engine.pull(context.clone()).await.unwrap();
    world.state.put(OPS_SINCE_SNAPSHOT, "50");
    world.clock.advance(60.0);

    let forged = crypto().generate_keyring(VAULT_ID).unwrap();
    world.publish_header(&make_header(&forged, Some(pointer(start() + Duration::seconds(30)))));
    world.publish_header(&make_header(
        &world.keyring,
        Some(pointer(world.clock.now() + Duration::minutes(10))),
    ));
    world.engine.pull(context.clone()).await.unwrap();
    assert_eq!(world.value(OPS_SINCE_SNAPSHOT).as_deref(), Some("50"));
    assert_eq!(world.value(LAST_SNAPSHOT_AT), Some(iso(start())));

    world.publish_header(&make_header(
        &world.keyring,
        Some(pointer(start() + Duration::seconds(30))),
    ));
    world.engine.pull(context).await.unwrap();
    assert_eq!(world.value(OPS_SINCE_SNAPSHOT).as_deref(), Some("0"));
    assert_eq!(
        world.value(LAST_SNAPSHOT_AT),
        Some(iso(start() + Duration::seconds(30)))
    );

    // Every valid header was at epoch 1: the floor stays at the first one.
    assert_eq!(
        world.stored_json(EPOCH_FLOOR),
        Some(json!({"epoch": 1, "message_id": 1}))
    );
}

// Keys messages

fn recipients(items: &[&DeviceIdentity]) -> std::collections::BTreeMap<String, Vec<u8>> {
    items
        .iter()
        .map(|item| (item.device_id.clone(), item.public_key.clone()))
        .collect()
}

#[tokio::test]
async fn a_keys_grant_from_a_registered_device_rotates_the_keyring_and_raises_the_floor() {
    let world = world();
    let sender = crypto().generate_device_identity();
    register(&world, &sender);
    let rotated = crypto().rotate_keyring(&world.keyring).unwrap();

    let context = world.engine.prepare(world.context().await).await.unwrap();
    let document = build_keys_message(
        &crypto(),
        &sender,
        &rotated,
        &recipients(&[&world.identity, &sender]),
        &[],
    )
    .unwrap();
    let keys_id = world
        .transport
        .add_document(SyncMessageKind::Keys, document, AddOptions::default());
    let (rekeyed, _) = world.engine.pull(context).await.unwrap();
    assert_eq!(rekeyed.keyring.current_epoch, 2);
    assert_eq!(world.vault.keyring(), Some(rekeyed.keyring.clone()));
    assert_eq!(
        world.stored_json(EPOCH_FLOOR),
        Some(json!({"epoch": 2, "message_id": keys_id}))
    );
}

#[tokio::test]
async fn a_keys_grant_from_an_unknown_sender_is_rejected_and_never_raises_the_floor() {
    let world = world();
    let stranger = crypto().generate_device_identity();
    let rotated = crypto().rotate_keyring(&world.keyring).unwrap();

    let context = world.engine.prepare(world.context().await).await.unwrap();
    let document = build_keys_message(&crypto(), &stranger, &rotated, &recipients(&[&world.identity]), &[]).unwrap();
    let keys_id = world
        .transport
        .add_document(SyncMessageKind::Keys, document, AddOptions::default());
    let (context, result) = world.engine.pull(context).await.unwrap();
    assert!(!result.device_removed);
    assert_eq!(context.keyring.current_epoch, 1);
    assert_eq!(
        skipped(&world),
        (keys_id, "keys".to_string(), "keys_sender_unknown".to_string())
    );
    assert_eq!(world.value(CURSOR), Some(keys_id.to_string()));

    assert!(world.vault.keyring_updates().is_empty());
    assert_eq!(
        world.stored_json(EPOCH_FLOOR),
        Some(json!({"epoch": 1, "message_id": 1}))
    );
}

#[tokio::test]
async fn keys_messages_of_another_vault_are_ignored() {
    let world = world();
    let sender = crypto().generate_device_identity();
    register(&world, &sender);
    let other = crypto()
        .rotate_keyring(&crypto().generate_keyring("vlt_other").unwrap())
        .unwrap();

    let context = world.engine.prepare(world.context().await).await.unwrap();
    let document = build_keys_message(&crypto(), &sender, &other, &recipients(&[&sender]), &[]).unwrap();
    world
        .transport
        .add_document(SyncMessageKind::Keys, document, AddOptions::default());
    let (_, result) = world.engine.pull(context).await.unwrap();
    assert!(!result.device_removed);

    assert!(world.value(DEVICE_REMOVED).is_none() && world.value(SKIPPED_MESSAGES).is_none());
    assert!(world.vault.keyring_updates().is_empty());
}

#[tokio::test]
async fn a_rotation_that_leaves_this_device_out_stops_sync_right_before_it() {
    let world = world();
    let sender = crypto().generate_device_identity();
    register(&world, &sender);
    let rotated = crypto().rotate_keyring(&world.keyring).unwrap();

    let context = world.engine.prepare(world.context().await).await.unwrap();
    let before = world.post_peer_batch(vec![upsert("fld_before", &hlc(0))], PeerBatch::default());
    let document = build_keys_message(&crypto(), &sender, &rotated, &recipients(&[&sender]), &[]).unwrap();
    let keys_id = world
        .transport
        .add_document(SyncMessageKind::Keys, document, AddOptions::default());
    world.post_peer_batch(vec![upsert("fld_after", &hlc(1))], PeerBatch::default());
    let (_, result) = world.engine.pull(context.clone()).await.unwrap();
    assert!(result.device_removed);
    assert_eq!(world.value(CURSOR), Some(before.to_string()));
    let removed = world.stored_json(DEVICE_REMOVED).unwrap();
    assert_eq!(
        (
            removed["device_id"].clone(),
            removed["epoch"].clone(),
            removed["message_id"].clone(),
            removed["by"].clone()
        ),
        (
            json!(world.device_id()),
            json!(2),
            json!(keys_id),
            json!(sender.device_id)
        )
    );
    assert_eq!(world.vault.forgot_keys(), 1);

    // Paused from now on: nothing is pulled, flushed, or snapshotted.
    let (_, again) = world.engine.pull(context.clone()).await.unwrap();
    assert!(again.device_removed && again.messages == 0);
    world.outbox.add(upsert("fld_local", &hlc(2)), None);
    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 0);
    assert!(!world.engine.maybe_snapshot(&context, true).await.unwrap());

    assert_eq!(ops_of(&world.applier.batches()), vec!["fld_before"]);
    assert!(world.transport.posted().is_empty());
}

#[tokio::test]
async fn a_removed_device_does_not_bootstrap_on_prepare() {
    let world = world();
    world
        .state
        .put(DEVICE_REMOVED, &json_text(&json!({"device_id": world.device_id()})));

    world.engine.prepare(world.context().await).await.unwrap();

    assert!(world.value(CURSOR).is_none() && world.value(BOOTSTRAP).is_none());
}

#[tokio::test]
async fn devices_a_pull_introduces_are_announced_once() {
    let world = EngineWorld::new(WorldOptions {
        notifier: true,
        introducing_applier: true,
        ..WorldOptions::default()
    });
    let mut known = Device::new("dev_known", "Old", DevicePlatform::Linux, "key", start());
    known.introduced_by = Some(PEER.to_string());
    world.devices.put(known);

    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.post_peer_batch(vec![upsert("fld_1", &hlc(0))], PeerBatch::default());
    world.engine.pull(context.clone()).await.unwrap();
    world.post_peer_batch(vec![upsert("fld_2", &hlc(1))], PeerBatch::default());
    world.engine.pull(context).await.unwrap();

    let events = world.notifier.as_ref().unwrap().events.lock().clone();
    assert_eq!(events, vec![new_device("dev_new", "Phone")]);
}

// Clock skew

#[tokio::test]
async fn own_posts_measure_the_clock_against_telegram_and_a_good_post_clears_it() {
    let world = world();
    let post = |offset: Duration| {
        let world = &world;
        async move {
            world.transport.set_date_offset(offset);
            let name = format!("fld_{}", world.transport.posted().len());
            world.outbox.add(upsert(&name, &hlc(0)), None);
            world.engine.flush(&world.context().await, true, None).await.unwrap();
            world.transport.max_message_id()
        }
    };

    world.engine.prepare(world.context().await).await.unwrap();
    let first = post(Duration::minutes(-10)).await;
    let skew = world.stored_json(CLOCK_SKEW).unwrap();
    assert_eq!(skew["skew_ms"], json!(600_000));
    assert_eq!(skew["message_id"], json!(first));
    // Within a minute of the stored value: not rewritten.
    post(Duration::minutes(-10) - Duration::seconds(30)).await;
    assert_eq!(
        world.stored_json(CLOCK_SKEW),
        Some(json!({"skew_ms": 600_000, "message_id": first, "at": iso(start())}))
    );
    post(Duration::zero()).await;
    assert_eq!(world.value(CLOCK_SKEW), None);
}

#[tokio::test]
async fn listed_messages_prove_a_clock_behind_and_clear_an_ahead_flag() {
    let world = world();
    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.post_peer_batch(
        vec![upsert("fld_1", &hlc(0))],
        peer(
            None,
            None,
            AddOptions {
                created_at: Some(start() + Duration::minutes(10)),
                ..AddOptions::default()
            },
        ),
    );
    world.engine.pull(context.clone()).await.unwrap();
    let skew = world.stored_json(CLOCK_SKEW).unwrap();
    assert_eq!(skew["skew_ms"], json!(-600_000));
    assert_eq!(skew["message_id"], Value::Null);

    // A recent message does not prove a clock behind is fixed; only an own post does.
    world.clock.advance(600.0);
    world.post_peer_batch(vec![upsert("fld_2", &hlc(1))], PeerBatch::default());
    world.engine.pull(context.clone()).await.unwrap();
    assert_eq!(world.stored_json(CLOCK_SKEW).unwrap()["skew_ms"], json!(-600_000));

    world.state.put(
        CLOCK_SKEW,
        &json_text(&json!({"skew_ms": 600_000, "message_id": 1, "at": iso(start())})),
    );
    world.post_peer_batch(vec![upsert("fld_3", &hlc(2))], PeerBatch::default());
    world.engine.pull(context).await.unwrap();
    assert_eq!(world.value(CLOCK_SKEW), None);
}

// Snapshots

#[tokio::test]
async fn snapshots_are_due_on_request_op_count_or_age_with_pending_ops() {
    let world = world_with(SyncPolicy {
        snapshot_after_ops: 10,
        snapshot_interval: Duration::hours(24),
        ..SyncPolicy::default()
    });
    world.state.put(LAST_SNAPSHOT_AT, &iso(start()));
    world.state.put(OPS_SINCE_SNAPSHOT, "0");
    world.clock.advance(48.0 * 3600.0);
    assert!(!world.engine.snapshot_due().await.unwrap());
    world.state.put(OPS_SINCE_SNAPSHOT, "1");
    assert!(world.engine.snapshot_due().await.unwrap());
    world.state.put(LAST_SNAPSHOT_AT, &iso(world.clock.now()));
    assert!(!world.engine.snapshot_due().await.unwrap());
    world.state.put(OPS_SINCE_SNAPSHOT, "10");
    assert!(world.engine.snapshot_due().await.unwrap());
    world.state.put(OPS_SINCE_SNAPSHOT, "0");
    world.engine.request_snapshot().await.unwrap();
    assert!(world.engine.snapshot_due().await.unwrap());
}

#[tokio::test]
async fn a_snapshot_needs_a_caught_up_device_and_an_empty_outbox_and_updates_the_header() {
    let world = world();
    *world.snapshots.states.lock() = vec![entity_state("fld_1", json!({"name": "A"}), &[("name", &hlc(0))])];
    *world.snapshots.purge_records.lock() = vec![("asset".to_string(), "asset_gone".to_string(), hlc(0))];

    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.engine.request_snapshot().await.unwrap();
    assert!(
        !world.engine.maybe_snapshot(&context, false).await.unwrap(),
        "not caught up yet"
    );
    world.engine.pull(context.clone()).await.unwrap();
    world.outbox.add(upsert("fld_pending", &hlc(0)), None);
    assert!(
        !world.engine.maybe_snapshot(&context, false).await.unwrap(),
        "local ops not published yet"
    );
    world.outbox.clear_rows();

    assert!(world.engine.maybe_snapshot(&context, false).await.unwrap());
    assert!(
        !world.engine.maybe_snapshot(&context, true).await.unwrap(),
        "must catch up again"
    );

    let header = world.vault.read_header().await.unwrap().expect("header");
    let pointer = header.snapshot.expect("snapshot pointer");
    let document = world.transport.message(pointer.message_id).document.expect("document");
    assert_eq!(pointer.sha256, Some(digest(&document)));
    let cursor: i64 = world.value(CURSOR).unwrap_or_else(|| "0".into()).parse().unwrap();
    assert_eq!(pointer.covers_through_message_id, cursor);
    let snapshot = parse_snapshot(
        &crypto()
            .open_json(&world.keyring, SealPurpose::Snapshot, &document, AAD, None)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snapshot.device_id, Some(world.device_id()));
    assert_eq!(snapshot.covers_through_message_id, pointer.covers_through_message_id);
    let ids: Vec<&str> = snapshot.states.iter().map(|state| state.entity_id.as_str()).collect();
    assert_eq!(ids, vec!["fld_1"]);
    assert_eq!(
        snapshot.purged,
        vec![("asset".to_string(), "asset_gone".to_string(), hlc(0))]
    );

    assert_eq!(world.value(SNAPSHOT_REQUESTED_AT), None);
    assert_eq!(world.value(OPS_SINCE_SNAPSHOT).as_deref(), Some("0"));
    assert_eq!(world.value(LAST_SNAPSHOT_AT), Some(iso(start())));
}

/// `an_op_with_a_malformed_clock_is_skipped_alone` is a known contract gap:
/// the contract (telegram-first.md § Bounded remote clocks) skips only the op with a malformed
/// HLC, but `SyncOperation` rejects the HLC while parsing the batch, so the engine passes over the whole batch
/// (skipped_messages, reason validation_failed). Same gap here; run with `--ignored` once it is fixed.
#[tokio::test]
#[ignore = "known contract gap : a malformed op HLC invalidates its whole batch"]
async fn an_op_with_a_malformed_clock_is_skipped_alone() {
    let world = world();
    let mut payload = Value::Object(
        SyncBatch {
            batch_id: "batch_mixed".into(),
            device_id: PEER.into(),
            ops: vec![upsert("fld_good", &hlc(0)), upsert("fld_bad", &hlc(1))],
        }
        .to_dict(),
    );
    payload["ops"][1]["hlc"] = json!("not-a-clock");
    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.transport.add_document(
        SyncMessageKind::Batch,
        seal_batch_payload(&world.keyring, &payload),
        AddOptions::default(),
    );
    world.engine.pull(context).await.unwrap();
    assert_eq!(ops_of(&world.applier.batches()), vec!["fld_good"]);
    assert_eq!(world.value(SKIPPED_OPS).as_deref(), Some("1"));
}

// Shared spaces

#[tokio::test]
async fn requeued_own_batches_never_write_resolved_secrets_to_the_outbox() {
    let old = crypto().generate_keyring(VAULT_ID).unwrap();
    let rotated = crypto().rotate_keyring(&old).unwrap();
    let world = EngineWorld::new(WorldOptions {
        keyring: Some(rotated.clone()),
        without_header: true,
        ..WorldOptions::default()
    });
    let space = "spc_AAAAAAAAAAAAAAAAAAAAAA";
    let private = json!({"key_version": 1, "sign_priv": "c2VjcmV0", "box_priv": "c2VjcmV0", "keyring": {}});
    let membership = upsert_of(
        SyncEntity::SpaceMembership,
        space,
        &hlc_at(start_ms(), 0, "dev_x"),
        json!({"keys": private, "role": "member"}),
        "dev_x",
    );
    let invite = upsert_of(
        SyncEntity::SpaceInvite,
        "inv_1",
        &hlc_at(start_ms(), 1, "dev_x"),
        json!({"secret": "c2VjcmV0", "space_id": space}),
        "dev_x",
    );
    let me = world.device_id();
    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.publish_header(&make_header(&rotated, None));
    let own = world.post_peer_batch(
        vec![membership.clone(), invite.clone()],
        peer(Some(&me), Some(&old), AddOptions::default()),
    );
    world.state.put(OWN_BATCHES, &json_text(&json!([own])));
    world.engine.pull(context).await.unwrap();

    let recorded = world.outbox.recorded();
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[0].fields["keys"],
        bento_domain::space_membership::secret_ref(&bento_domain::space_membership::member_store_name(space))
    );
    assert_eq!(
        recorded[1].fields["secret"],
        bento_domain::space_membership::secret_ref(&bento_domain::space_membership::invite_store_name("inv_1"))
    );
    assert_eq!(recorded[0].fields["role"], json!("member"));
    for op in &recorded {
        assert!(!serde_json::to_string(&op.fields).unwrap().contains("c2VjcmV0"));
    }
}

#[tokio::test]
async fn personal_entities_with_secrets_are_posted_in_batches_of_their_own() {
    let world = world();
    let context = world.engine.prepare(world.context().await).await.unwrap();
    let membership = upsert_of(
        SyncEntity::SpaceMembership,
        "spc_AAAAAAAAAAAAAAAAAAAAAA",
        &hlc(1),
        json!({"role": "member"}),
        PEER,
    );
    world.outbox.add(upsert("fld_1", &hlc(0)), None);
    world.outbox.add(membership.clone(), None);
    world.outbox.add(upsert("fld_2", &hlc(2)), None);
    let before = world.transport.posted().len();
    world.engine.flush(&context, true, None).await.unwrap();
    assert_eq!(world.transport.posted().len(), before + 2);
    let plain = posted_batch(&world, Some(before), None);
    let secret = posted_batch(&world, Some(before + 1), None);
    assert_eq!(
        plain.ops.iter().map(|op| op.entity_id.as_str()).collect::<Vec<_>>(),
        vec!["fld_1", "fld_2"]
    );
    assert_eq!(secret.ops, vec![membership]);
}

/// `SecretEntitiesPort` with fixed states that remembers what a snapshot handed over.
#[derive(Default)]
struct MemorySecrets {
    states: Vec<EntityState>,
    applied: parking_lot::Mutex<Vec<EntityState>>,
    /// Entity ids of the ops received, in order.
    received: parking_lot::Mutex<Vec<String>>,
    /// Fails once at an op of this entity.
    fails_at: parking_lot::Mutex<Option<String>>,
}

impl MemorySecrets {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.received.lock())
    }
}

#[async_trait::async_trait]
impl SecretEntitiesPort for MemorySecrets {
    async fn resolve(&self, operation: &SyncOperation) -> Result<Option<SyncOperation>, DomainError> {
        Ok(Some(operation.clone()))
    }

    async fn apply(&self, operations: &[SyncOperation]) -> Result<i64, DomainError> {
        let ids: Vec<String> = operations.iter().map(|op| op.entity_id.clone()).collect();
        let mut fails_at = self.fails_at.lock();
        if fails_at.as_ref().is_some_and(|id| ids.contains(id)) {
            *fails_at = None;
            return Err(DomainError::simple(TELEGRAM_NETWORK, "No network"));
        }
        self.received.lock().extend(ids);
        Ok(operations.len() as i64)
    }

    async fn states(&self) -> Result<Vec<EntityState>, DomainError> {
        Ok(self.states.clone())
    }

    async fn apply_states(&self, states: &[EntityState]) -> Result<i64, DomainError> {
        self.applied.lock().extend(states.iter().cloned());
        Ok(states.len() as i64)
    }
}

#[tokio::test]
async fn s35_r5_personal_snapshots_carry_the_space_entities_apart() {
    let membership = EntityState {
        entity: SyncEntity::SpaceMembership,
        ..entity_state("spc_1", json!({"role": "member"}), &[("role", &hlc(0))])
    };
    for states in [vec![membership], Vec::new()] {
        let secrets = Arc::new(MemorySecrets {
            states: states.clone(),
            ..MemorySecrets::default()
        });
        let world = EngineWorld::new(WorldOptions {
            secrets: Some(secrets.clone()),
            ..WorldOptions::default()
        });
        let folder = entity_state("fld_1", json!({"name": "A"}), &[("name", &hlc(0))]);
        *world.snapshots.states.lock() = vec![folder.clone()];
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert!(world.engine.maybe_snapshot(&context, true).await.unwrap());
        let header = world.vault.read_header().await.unwrap().expect("header");
        let message_id = header.snapshot.expect("pointer").message_id;
        let document = world.transport.message(message_id).document.expect("document");
        let payload = crypto()
            .open_json(&world.keyring, SealPurpose::Snapshot, &document, AAD, None)
            .unwrap();
        assert_eq!(payload["states"].as_array().unwrap().len(), 1);
        assert_eq!(payload.get("secret_states").is_some(), !states.is_empty());
        let noted = (!states.is_empty()).then(|| world.value(LAST_SNAPSHOT_AT)).flatten();
        assert_eq!(world.value(SPACE_ENTITY_SNAPSHOT_AT), noted);

        // Another start from this snapshot: each entity goes where it belongs.
        world.state.remove(CURSOR);
        world.engine.prepare(context).await.unwrap();
        assert_eq!(world.applier.snapshots()[0].0, vec![folder]);
        assert_eq!(secrets.applied.lock().clone(), states);
    }
}

/// This device of `world` starts again with shared spaces turned on.
fn with_spaces_on(world: &EngineWorld, secrets: &Arc<MemorySecrets>) -> SyncEngine {
    with_spaces_and_budget(world, secrets, SyncPolicy::default().passed_budget_seconds)
}

fn with_spaces_and_budget(world: &EngineWorld, secrets: &Arc<MemorySecrets>, budget_seconds: f64) -> SyncEngine {
    let secrets: Arc<dyn SecretEntitiesPort> = secrets.clone();
    SyncEngine::new(
        SyncEngineDeps {
            vault: world.vault.clone(),
            transport: world.transport.clone(),
            crypto: world.crypto.clone(),
            outbox: world.outbox.clone(),
            state: world.state.clone(),
            applier: world.applier.clone(),
            snapshots: world.snapshots.clone(),
            hlc: world.hlc.clone(),
            holds: world.holds.clone(),
            publisher: world.publisher.clone(),
            devices: world.devices.clone(),
            clock: world.clock.clone(),
        },
        SyncEngineOptions {
            policy: SyncPolicy {
                list_page_size: 2,
                secret_entities_since: start(),
                later_fields_since: start(),
                passed_budget_seconds: budget_seconds,
                ..SyncPolicy::default()
            },
            sleep: world.monotonic.sleep_fn(),
            monotonic: world.monotonic.monotonic_fn(),
            secrets: Some(secrets),
            ..SyncEngineOptions::default()
        },
    )
}

fn membership_op(space_id: &str, counter: i64) -> SyncOperation {
    let fields = json!({"role": "member"});
    upsert_of(SyncEntity::SpaceMembership, space_id, &hlc(counter), fields, PEER)
}

#[tokio::test]
async fn entities_passed_over_with_spaces_off_are_read_once_they_are_on() {
    let world = world();
    let secrets = Arc::new(MemorySecrets::default());
    let context = world.engine.prepare(world.context().await).await.unwrap();
    let before_spaces = AddOptions {
        created_at: Some(start() - Duration::days(90)),
        ..AddOptions::default()
    };
    let old = world.post_peer_batch(vec![upsert("fld_old", &hlc(0))], peer(None, None, before_spaces));
    world.post_peer_batch(vec![membership_op("spc_1", 1)], PeerBatch::default());
    world.post_peer_batch(vec![upsert("fld_1", &hlc(2))], PeerBatch::default());
    world.post_peer_batch(vec![membership_op("spc_2", 3)], PeerBatch::default());
    world.engine.pull(context.clone()).await.unwrap();
    let applied = world.applier.batches().len();
    let skipped_before = world.value(SKIPPED_MESSAGES);

    // On, with something new in the channel: in the order of the channel, and nothing of the library twice.
    world.post_peer_batch(vec![membership_op("spc_3", 4)], PeerBatch::default());
    let downloads = world.transport.downloads().len();
    let on = with_spaces_on(&world, &secrets);
    on.pull(context.clone()).await.unwrap();
    assert_eq!(secrets.take(), ["spc_1", "spc_2", "spc_3"]);
    assert_eq!(world.applier.batches().len(), applied);
    assert_eq!(world.value(SKIPPED_MESSAGES), skipped_before);
    let downloaded = world.transport.downloads()[downloads..].to_vec();
    assert!(!downloaded.contains(&old), "from before there were spaces");

    // Once, also for another process.
    let downloads = world.transport.downloads().len();
    on.pull(context.clone()).await.unwrap();
    with_spaces_on(&world, &secrets).pull(context.clone()).await.unwrap();
    assert_eq!(world.transport.downloads().len(), downloads);
    assert!(secrets.take().is_empty());

    // Off and on again: only what came meanwhile.
    world.post_peer_batch(vec![membership_op("spc_4", 5)], PeerBatch::default());
    world.engine.pull(context.clone()).await.unwrap();
    let downloads = world.transport.downloads().len();
    with_spaces_on(&world, &secrets).pull(context).await.unwrap();
    assert_eq!(secrets.take(), ["spc_4"]);
    assert_eq!(world.transport.downloads().len(), downloads + 1);
}

/// What one analysis says about a photo, with the fields an older release drops.
fn index_op(asset_id: &str, counter: i64, fields: Value) -> SyncOperation {
    upsert_of(SyncEntity::AssetIndex, asset_id, &hlc(counter), fields, PEER)
}

#[tokio::test]
async fn fields_an_older_release_dropped_are_read_once_after_the_update() {
    let world = world();
    let secrets = Arc::new(MemorySecrets::default());
    let context = world.engine.prepare(world.context().await).await.unwrap();
    let pets = json!({"model": "m", "items": []});
    world.post_peer_batch(
        vec![
            index_op("asset_1", 1, json!({"ocr_text": "x", "pets": pets})),
            upsert("fld_1", &hlc(2)),
        ],
        PeerBatch::default(),
    );
    world.post_peer_batch(
        vec![index_op("asset_2", 3, json!({"ocr_text": "y"}))],
        PeerBatch::default(),
    );
    world.post_peer_batch(
        vec![index_op("asset_1", 4, json!({"pet_labels": []}))],
        PeerBatch::default(),
    );
    world.engine.pull(context.clone()).await.unwrap();
    let applied = world.applier.batches().len();

    // As the older release left it: the cursor moved and nobody wrote down who read what.
    world.state.remove(LATER_FIELDS_READ);
    let updated = with_spaces_on(&world, &secrets);
    updated.pull(context.clone()).await.unwrap();
    let batches = world.applier.batches();
    let again: Vec<(String, Value)> = batches[applied..]
        .iter()
        .flat_map(|batch| batch.operations.iter())
        .map(|operation| (operation.entity_id.clone(), Value::Object(operation.fields.clone())))
        .collect();
    assert_eq!(
        again,
        [
            ("asset_1".to_string(), json!({"pets": pets})),
            ("asset_1".to_string(), json!({"pet_labels": []})),
        ],
        "only those fields"
    );

    let downloads = world.transport.downloads().len();
    updated.pull(context).await.unwrap();
    assert_eq!(world.transport.downloads().len(), downloads, "once");
}

#[tokio::test]
async fn a_snapshot_says_whether_it_has_the_later_fields() {
    let world = world();
    let context = world.engine.prepare(world.context().await).await.unwrap();
    world.post_peer_batch(vec![upsert("fld_1", &hlc(1))], PeerBatch::default());
    world.engine.pull(context.clone()).await.unwrap();
    assert!(world.engine.maybe_snapshot(&context, true).await.unwrap());
    world.state.remove(CURSOR);
    world.state.remove(LATER_FIELDS_READ);
    world.engine.prepare(context).await.unwrap();
    assert!(world.value(LATER_FIELDS_READ).is_some(), "nothing is left to read");

    // Made by an older release.
    let world = without_header();
    let document = snapshot_document(&world.keyring, VAULT_ID, 7);
    let message_id = world
        .transport
        .add_document(SyncMessageKind::Snapshot, document.clone(), AddOptions::default());
    world.publish_header(&make_header(
        &world.keyring,
        Some(SnapshotPointer {
            message_id,
            covers_through_message_id: 7,
            created_at: start(),
            sha256: Some(digest(&document)),
        }),
    ));
    world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.value(CURSOR).as_deref(), Some("7"));
    assert!(world.value(LATER_FIELDS_READ).is_none());
}

#[tokio::test]
async fn reading_passed_entities_goes_on_after_a_failure_and_refuses_what_the_pull_refused() {
    let old = crypto().generate_keyring(VAULT_ID).unwrap();
    let rotated = crypto().rotate_keyring(&old).unwrap();
    let world = EngineWorld::new(WorldOptions {
        keyring: Some(rotated.clone()),
        without_header: true,
        ..WorldOptions::default()
    });
    let secrets = Arc::new(MemorySecrets::default());
    let context = world.engine.prepare(world.context().await).await.unwrap();
    let with_old_key = || peer(None, Some(&old), AddOptions::default());
    let me = world.device_id();
    world.post_peer_batch(vec![membership_op("spc_1", 1)], with_old_key());
    world.publish_header(&make_header(&rotated, None));
    // A device that was removed still has the old key.
    world.post_peer_batch(vec![membership_op("spc_stale", 2)], with_old_key());
    world.post_peer_batch(
        vec![membership_op("spc_own", 3)],
        peer(Some(&me), None, AddOptions::default()),
    );
    let ahead = hlc_at(start_ms() + 2 * MAX_CLOCK_SKEW_MS, 0, PEER);
    let fields = json!({"role": "member"});
    let ahead = upsert_of(SyncEntity::SpaceMembership, "spc_ahead", &ahead, fields, PEER);
    world.post_peer_batch(vec![ahead, membership_op("spc_2", 4)], PeerBatch::default());
    world.engine.pull(context.clone()).await.unwrap();
    let skipped_ops = world.value(SKIPPED_OPS);

    // The library does not wait for them.
    world.post_peer_batch(vec![upsert("fld_new", &hlc(5))], PeerBatch::default());
    let applied = world.applier.batches().len();
    *secrets.fails_at.lock() = Some("spc_2".to_string());
    let on = with_spaces_on(&world, &secrets);
    on.pull(context.clone()).await.unwrap();
    assert_eq!(secrets.take(), ["spc_1"]);
    assert_eq!(world.applier.batches().len(), applied + 1);
    on.pull(context.clone()).await.unwrap();
    assert!(secrets.take().is_empty(), "left alone for a while");
    world.monotonic.add(on.policy().passed_retry_seconds);
    on.pull(context).await.unwrap();
    assert_eq!(secrets.take(), ["spc_2"], "from where it stopped");
    assert_eq!(world.value(SKIPPED_OPS), skipped_ops, "counted the first time");
}

#[tokio::test]
async fn reading_passed_entities_takes_little_of_each_pull() {
    let world = world();
    let secrets = Arc::new(MemorySecrets::default());
    let context = world.engine.prepare(world.context().await).await.unwrap();
    for counter in 1..=5 {
        world.post_peer_batch(
            vec![membership_op(&format!("spc_{counter}"), counter)],
            PeerBatch::default(),
        );
    }
    world.engine.pull(context.clone()).await.unwrap();
    world.post_peer_batch(vec![upsert("fld_new", &hlc(6))], PeerBatch::default());
    let applied = world.applier.batches().len();

    // Without any time, one message per pull.
    let on = with_spaces_and_budget(&world, &secrets, 0.0);
    on.pull(context.clone()).await.unwrap();
    assert_eq!(world.applier.batches().len(), applied + 1, "the library is up to date");
    let mut found = secrets.take();
    assert!(found.len() <= 1, "{found:?}");
    for _ in 0..10 {
        on.pull(context.clone()).await.unwrap();
        found.extend(secrets.take());
    }
    assert_eq!(found, ["spc_1", "spc_2", "spc_3", "spc_4", "spc_5"]);

    let downloads = world.transport.downloads().len();
    on.pull(context).await.unwrap();
    assert_eq!(world.transport.downloads().len(), downloads, "nothing is left");
    assert_eq!(world.applier.batches().len(), applied + 1);
}

#[tokio::test]
async fn s35_r8_deleted_messages_are_passed_over() {
    let world = world();
    let context = world.engine.prepare(world.context().await).await.unwrap();
    // Listed, but its document is gone by the time it is downloaded.
    world.transport.add_text(SyncMessageKind::Batch, "", false);
    world.post_peer_batch(vec![upsert("fld_1", &hlc(0))], PeerBatch::default());
    // An edited invitation message is nothing the pull judges.
    world.transport.add_document(
        SyncMessageKind::Invite,
        b"{}".to_vec(),
        AddOptions {
            edited: true,
            ..AddOptions::default()
        },
    );
    world.engine.pull(context).await.unwrap();
    assert_eq!(ops_of(&world.applier.batches()), vec!["fld_1"]);
    assert_eq!(world.value(SKIPPED_MESSAGES).as_deref(), Some("1"));
    assert_eq!(
        world.stored_json(LAST_SKIPPED).unwrap()["reason"],
        json!("sync_message_missing")
    );

    let world = without_header();
    let document = snapshot_document(&world.keyring, VAULT_ID, 7);
    let pointer = SnapshotPointer {
        message_id: 99,
        covers_through_message_id: 7,
        created_at: start(),
        sha256: Some(digest(&document)),
    };
    world.publish_header(&make_header(&world.keyring, Some(pointer)));
    world.engine.prepare(world.context().await).await.unwrap();
    assert_eq!(world.value(CURSOR).as_deref(), Some("0"), "replays from the start");
}

mod shared_spaces {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use bento_domain::errors::VALIDATION_FAILED;
    use bento_domain::security::{SealPurpose, VaultKeyring};
    use bento_domain::space_crypto::{
        SIG_FIELD, document_signing_message, key_commitment, keys_grant_aad, payload_signing_message,
        rekey_proof_message,
    };
    use bento_domain::space_membership::{MemberKeys, PendingMemberKeys, keyring_to_json};
    use bento_domain::space_rules::{
        KeysGrant, MemberEntry, Rekey, SpaceHeader, SpaceKeysMessage, SpaceSnapshotPointer, accept_space_header,
        check_signed,
    };
    use bento_domain::spaces::{SpaceEndReason, SpaceRole};
    use bento_domain::sync::{SyncEntity, SyncMessageKind};
    use bento_domain::sync_codec::b64url_encode;
    use bento_domain::sync_state::{
        CURSOR, EPOCH_FLOOR, LAST_SKIPPED, SKIPPED_MESSAGES, SKIPPED_OPS, SPACE_KEYS_MISSING, SPACE_REMOVED,
    };
    use bento_domain::vault::canonical_json;
    use bento_ports::security::{SpaceCryptoPort, VaultCryptoPort};
    use bento_ports::spaces::{SpaceRegistryPort, SpaceSessionPort};
    use bento_ports::sync::AttributionRow;
    use bento_ports::telegram::VaultTransportPort;
    use bento_ports::vault::VaultContext;

    use crate::sync::engine::digest;
    use crate::sync::shared::SPACE_KEYS_UNREADABLE;
    use crate::sync::snapshot::{SnapshotPayloadInput, parse_snapshot, snapshot_payload};
    use crate::sync::test_support::{
        AddOptions, EngineWorld, FakeSpaceCrypto, PEER, SPACE_ID, SharedOptions, SharedParts, WorldOptions,
        entity_state, hlc_at, ops_of, start, start_ms, upsert, upsert_of,
    };

    const LAYOUT: (i64, i64) = (-2001, -2002);

    fn shared_world(me: i64) -> EngineWorld {
        EngineWorld::new(WorldOptions {
            shared: Some(SharedOptions {
                me,
                ..SharedOptions::default()
            }),
            ..WorldOptions::default()
        })
    }

    fn hlc(counter: i64) -> String {
        hlc_at(start_ms(), counter, PEER)
    }

    fn last_reason(world: &EngineWorld) -> String {
        world.stored_json(LAST_SKIPPED).expect("last skipped")["reason"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn sign_document(shared: &SharedParts, keys: &MemberKeys, mut document: serde_json::Map<String, Value>) -> Vec<u8> {
        let signature = shared.crypto.sign(keys, &document_signing_message(&document)).unwrap();
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
        canonical_json(&Value::Object(document))
    }

    fn signed_header(shared: &SharedParts, signer: i64, pointer: Option<&SpaceSnapshotPointer>) -> String {
        let keys = shared.keys_of(signer);
        let document = SpaceHeader::unsigned_document(
            SPACE_ID,
            "2026-01-01T00:00:00.000000Z",
            LAYOUT,
            (signer, keys.key_version),
            pointer,
        );
        String::from_utf8(sign_document(shared, &keys, document)).unwrap()
    }

    /// A `space-keys` document from `sender` (signed with its registered keys) granting `keyring` to `grantees`.
    fn keys_document(
        shared: &SharedParts,
        sender: i64,
        epoch: i64,
        keyring: &VaultKeyring,
        grantees: &[(i64, MemberKeys)],
        removed: &[i64],
        rekey: Option<&Rekey>,
    ) -> Vec<u8> {
        let plaintext = canonical_json(&keyring_to_json(keyring));
        let aad = keys_grant_aad(SPACE_ID, epoch);
        let grants: BTreeMap<i64, KeysGrant> = grantees
            .iter()
            .map(|(user_id, keys)| {
                let sealed = shared
                    .crypto
                    .seal_for_member(&FakeSpaceCrypto::box_pub(keys), &plaintext, &aad)
                    .unwrap();
                (
                    *user_id,
                    KeysGrant {
                        key_version: keys.key_version,
                        sealed,
                    },
                )
            })
            .collect();
        let sender_keys = shared.keys_of(sender);
        let document = SpaceKeysMessage::unsigned_document(
            SPACE_ID,
            epoch,
            (sender, sender_keys.key_version),
            rekey,
            removed,
            &grants,
            &key_commitment(SPACE_ID, epoch, keyring.keys.get(&epoch).map_or(&[][..], Vec::as_slice)),
        );
        sign_document(shared, &sender_keys, document)
    }

    fn grantees(shared: &SharedParts, users: &[i64]) -> Vec<(i64, MemberKeys)> {
        users
            .iter()
            .map(|user_id| (*user_id, shared.keys_of(*user_id)))
            .collect()
    }

    #[tokio::test]
    async fn a_shared_context_needs_the_shared_options_and_a_member_signer() {
        let personal = EngineWorld::new(WorldOptions::default());
        let world = shared_world(2);
        let context = world.context().await;
        let error = personal.engine.prepare(context.clone()).await.unwrap_err();
        assert_eq!(error.code, VALIDATION_FAILED);

        let unsigned = VaultContext {
            member: None,
            ..context
        };
        assert_eq!(
            world.engine.prepare(unsigned.clone()).await.unwrap_err().code,
            VALIDATION_FAILED
        );
        assert_eq!(world.engine.pull(unsigned).await.unwrap_err().code, VALIDATION_FAILED);
    }

    #[tokio::test]
    async fn member_batches_apply_only_with_a_valid_signature_from_an_active_member() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let carlos = shared.keys_of(3);
        let transport = &world.transport;
        let add = |document: Vec<u8>| transport.add_document(SyncMessageKind::Batch, document, AddOptions::default());

        add(shared.signed_batch(
            &world.keyring,
            3,
            &carlos,
            vec![
                upsert("fld_good", &hlc(0)),
                upsert_of(SyncEntity::Member, "7", &hlc(1), json!({"role": "member"}), PEER),
            ],
            "dev_carlos",
        ));
        let (context, _) = world.engine.pull(context).await.unwrap();
        let batches = world.applier.batches();
        assert_eq!(
            ops_of(&batches),
            vec!["fld_good"],
            "a member row is the owner's to create"
        );
        assert_eq!(batches[0].sender.as_deref(), Some("3"));
        assert_eq!(world.value(SKIPPED_OPS).as_deref(), Some("1"));

        let impostor = shared.crypto.generate_member_keys(1);
        let stale = MemberKeys {
            key_version: 2,
            ..carlos.clone()
        };
        let mut context = context;
        for (user_id, keys, why) in [
            (3, &impostor, "signature"),
            (9, &impostor, "member_unknown"),
            (3, &stale, "key_version"),
        ] {
            add(shared.signed_batch(&world.keyring, user_id, keys, vec![upsert("fld_bad", &hlc(2))], "dev_x"));
            context = world.engine.pull(context).await.unwrap().0;
            assert_eq!(last_reason(&world), why);
        }
        assert_eq!(world.value(SKIPPED_MESSAGES).as_deref(), Some("3"));
        assert_eq!(world.applier.batches().len(), 1);
    }

    #[tokio::test]
    async fn own_batches_are_signed_by_this_member_and_not_applied_again() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        world.outbox.add(
            upsert_of(
                SyncEntity::Folder,
                "fld_mine",
                &hlc(0),
                json!({"name": "M"}),
                &world.device_id(),
            ),
            None,
        );
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);

        let (kind, envelope) = world.transport.posted().last().cloned().unwrap();
        assert_eq!(kind, SyncMessageKind::Batch);
        let opened = shared
            .crypto
            .open_signed_json(&world.keyring, SealPurpose::Sync, &envelope, SPACE_ID.as_bytes(), None)
            .unwrap();
        assert_eq!((opened.user_id, opened.key_version), (2, 1));
        let registry = shared.spaces.registry(SPACE_ID).await.unwrap();
        let message = payload_signing_message(SPACE_ID, SealPurpose::Sync, opened.epoch, &opened.compressed);
        assert!(check_signed(&registry, 2, 1, &message, &opened.signature, shared.crypto.verifier()).is_ok());

        world.engine.pull(context).await.unwrap();
        assert!(world.applier.batches().is_empty());
    }

    #[tokio::test]
    async fn only_owner_devices_snapshot_a_shared_space_and_sign_its_header() {
        let member = shared_world(2);
        let context = member.engine.prepare(member.context().await).await.unwrap();
        let (context, _) = member.engine.pull(context).await.unwrap();
        assert!(!member.engine.maybe_snapshot(&context, true).await.unwrap());
        assert!(member.transport.posted().is_empty());

        let owner = shared_world(1);
        let shared = owner.shared();
        let rows = vec![AttributionRow {
            entity: SyncEntity::Asset,
            entity_id: "asset_1".into(),
            added_by: Some(3),
            deleted_by: None,
        }];
        *owner.snapshots.attribution_rows.lock() = rows.clone();
        let context = owner.engine.prepare(owner.context().await).await.unwrap();
        let (context, _) = owner.engine.pull(context).await.unwrap();
        assert!(owner.engine.maybe_snapshot(&context, true).await.unwrap());

        let text = owner
            .transport
            .read_header_text(&context.layout)
            .await
            .unwrap()
            .expect("header");
        let header = SpaceHeader::parse(&text).unwrap();
        let registry = shared.spaces.registry(SPACE_ID).await.unwrap();
        assert!(accept_space_header(
            &header,
            &registry,
            LAYOUT,
            false,
            shared.crypto.verifier()
        ));
        let pointer = header.snapshot.expect("snapshot pointer");
        let document = owner.transport.message(pointer.message_id).document.expect("document");
        assert_eq!(pointer.sha256, digest(&document));
        let opened = shared
            .crypto
            .open_signed_json(
                &owner.keyring,
                SealPurpose::Snapshot,
                &document,
                SPACE_ID.as_bytes(),
                None,
            )
            .unwrap();
        assert_eq!(opened.user_id, 1);
        let snapshot = parse_snapshot(&opened.payload).unwrap();
        assert_eq!(snapshot.vault_id, SPACE_ID);
        assert_eq!(snapshot.attribution, rows);
    }

    #[tokio::test]
    async fn a_member_bootstraps_from_the_owner_snapshot_and_ignores_a_header_the_owner_did_not_sign() {
        let world = shared_world(2);
        let shared = world.shared();
        let states = vec![entity_state("fld_1", json!({"name": "A"}), &[("name", &hlc(0))])];
        let rows = vec![AttributionRow {
            entity: SyncEntity::Folder,
            entity_id: "fld_1".into(),
            added_by: Some(1),
            deleted_by: None,
        }];
        let payload = snapshot_payload(&SnapshotPayloadInput {
            snapshot_id: "snap_1",
            device_id: "dev_owner",
            vault_id: SPACE_ID,
            covers_through_message_id: 5,
            created_at: start(),
            states: &states,
            secret_states: &[],
            purged: &[],
            attribution: &rows,
        });
        let mut payload = payload;
        payload[crate::sync::shared::CHANNEL_EPOCH_FIELD] = json!(1);
        let envelope = shared
            .crypto
            .seal_signed_json(
                &world.keyring,
                SealPurpose::Snapshot,
                &payload,
                SPACE_ID.as_bytes(),
                SPACE_ID,
                1,
                &shared.keys_of(1),
            )
            .unwrap();
        let snapshot_id =
            world
                .transport
                .add_document(SyncMessageKind::Snapshot, envelope.clone(), AddOptions::default());
        let pointer = SpaceSnapshotPointer {
            message_id: snapshot_id,
            covers_through_message_id: 5,
            created_at: start(),
            sha256: digest(&envelope),
            epoch: 1,
        };

        let header_id = world.transport.add_text(
            SyncMessageKind::Header,
            &signed_header(shared, 1, Some(&pointer)),
            false,
        );
        world.transport.set_header_id(header_id);

        world.engine.prepare(world.context().await).await.unwrap();
        let snapshots = world.applier.snapshots();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].0, states);
        assert_eq!(world.applier.attribution.lock().clone(), rows);
        assert_eq!(world.value(CURSOR).as_deref(), Some("5"));
        assert_eq!(
            world.stored_json(EPOCH_FLOOR),
            Some(json!({"epoch": 1, "message_id": 5}))
        );

        // A header the owner did not sign counts as no header: the device replays from the first message.
        let replaying = shared_world(2);
        let header_id = replaying.transport.add_text(
            SyncMessageKind::Header,
            &signed_header(replaying.shared(), 3, None),
            false,
        );
        replaying.transport.set_header_id(header_id);
        replaying.engine.prepare(replaying.context().await).await.unwrap();
        assert!(replaying.applier.snapshots().is_empty());
        assert_eq!(replaying.value(CURSOR).as_deref(), Some("0"));
        assert_eq!(replaying.stored_json(EPOCH_FLOOR), None);
    }

    #[tokio::test]
    async fn an_owner_keys_message_adds_the_epoch_and_a_removal_unmounts_the_space() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let everyone = grantees(shared, &[1, 2, 3]);
        let keys_id = world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document(shared, 1, 2, &rotated, &everyone, &[], None),
            AddOptions::default(),
        );
        let (context, result) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring.current_epoch, 2);
        assert_eq!(
            shared
                .spaces
                .keyring_updates
                .lock()
                .last()
                .map(|keyring| keyring.current_epoch),
            Some(2)
        );
        assert_eq!(
            world.stored_json(EPOCH_FLOOR),
            Some(json!({"epoch": 2, "message_id": keys_id}))
        );
        assert_eq!(shared.membership.calls.lock().clone(), vec![SPACE_ID.to_string()]);
        assert!(!result.space_removed);

        // The same epoch again is not the next one.
        world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document(shared, 1, 2, &rotated, &everyone, &[], None),
            AddOptions::default(),
        );
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(last_reason(&world), "epoch");
        // Only the owner removes members.
        world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document(shared, 3, 3, &rotated, &grantees(shared, &[1, 3]), &[2], None),
            AddOptions::default(),
        );
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(last_reason(&world), "removal");

        let after_removal = world.crypto.rotate_keyring(&rotated).unwrap();
        world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document(shared, 1, 3, &after_removal, &grantees(shared, &[1, 3]), &[2], None),
            AddOptions::default(),
        );
        let (context, result) = world.engine.pull(context).await.unwrap();
        assert!(result.space_removed && !result.device_removed);
        assert_eq!(world.stored_json(SPACE_REMOVED).expect("removed")["by"], json!(1));
        assert_eq!(
            shared.spaces.unmounted.lock().clone(),
            vec![(SPACE_ID.to_string(), SpaceEndReason::Removed)]
        );
        let (_, again) = world.engine.pull(context.clone()).await.unwrap();
        assert!(again.space_removed && again.messages == 0);
        world.outbox.add(upsert("fld_late", &hlc(0)), None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 0);
        assert!(!world.engine.maybe_snapshot(&context, true).await.unwrap());
    }

    #[tokio::test]
    async fn a_grant_for_newer_member_keys_waits_for_personal_sync_without_moving_the_cursor() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        // Another device of this person re-keys: the grant is for keys this device does not hold yet.
        let renewed = shared.crypto.generate_member_keys(2);
        let sign_pub = FakeSpaceCrypto::sign_pub(&renewed);
        let box_pub = FakeSpaceCrypto::box_pub(&renewed);
        let proof = shared
            .crypto
            .sign(&renewed, &rekey_proof_message(SPACE_ID, 2, 2, &sign_pub, &box_pub))
            .unwrap();
        let rekey = Rekey {
            key_version: 2,
            sign_pub,
            box_pub,
            proof,
        };
        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let mut granted = grantees(shared, &[1, 3]);
        granted.push((2, renewed.clone()));
        world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document(shared, 2, 2, &rotated, &granted, &[], Some(&rekey)),
            AddOptions::default(),
        );

        let error = world.engine.pull(context.clone()).await.unwrap_err();
        assert_eq!(error.code, SPACE_KEYS_UNREADABLE);
        assert_eq!(world.value(CURSOR).as_deref(), Some("0"));

        shared.spaces.set_member_keys(2, renewed);
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring.current_epoch, 2);
        let registry = shared.spaces.registry(SPACE_ID).await.unwrap();
        assert_eq!(registry.member(2).map(|member| member.key_version), Some(2));
        assert_eq!(shared.membership.calls.lock().len(), 1);
    }

    /// A keys document whose grants open to the given keyrings; it commits to `committed`'s key.
    fn keys_document_granting(
        shared: &SharedParts,
        sender: i64,
        epoch: i64,
        committed: &VaultKeyring,
        grants: &[(i64, MemberKeys, VaultKeyring)],
        rekey: Option<&Rekey>,
    ) -> Vec<u8> {
        let aad = keys_grant_aad(SPACE_ID, epoch);
        let grants: BTreeMap<i64, KeysGrant> = grants
            .iter()
            .map(|(user_id, keys, keyring)| {
                let plaintext = canonical_json(&keyring_to_json(keyring));
                let sealed = shared
                    .crypto
                    .seal_for_member(&FakeSpaceCrypto::box_pub(keys), &plaintext, &aad)
                    .unwrap();
                (
                    *user_id,
                    KeysGrant {
                        key_version: keys.key_version,
                        sealed,
                    },
                )
            })
            .collect();
        let sender_keys = shared.keys_of(sender);
        let document = SpaceKeysMessage::unsigned_document(
            SPACE_ID,
            epoch,
            (sender, sender_keys.key_version),
            rekey,
            &[],
            &grants,
            &key_commitment(SPACE_ID, epoch, &committed.keys[&epoch]),
        );
        sign_document(shared, &sender_keys, document)
    }

    fn rekey_of(shared: &SharedParts, user_id: i64, keys: &MemberKeys) -> Rekey {
        let sign_pub = FakeSpaceCrypto::sign_pub(keys);
        let box_pub = FakeSpaceCrypto::box_pub(keys);
        let proof = shared
            .crypto
            .sign(
                keys,
                &rekey_proof_message(SPACE_ID, user_id, keys.key_version, &sign_pub, &box_pub),
            )
            .unwrap();
        Rekey {
            key_version: keys.key_version,
            sign_pub,
            box_pub,
            proof,
        }
    }

    #[tokio::test]
    async fn a_forged_grant_stops_the_pull_keeps_the_registry_and_a_repair_delivers_the_key() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        // Member 3 re-keys: everyone gets the real epoch 2 key but this person (2) gets another one.
        let renewed = shared.crypto.generate_member_keys(2);
        let real = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let forged = world.crypto.rotate_keyring(&world.keyring).unwrap();
        assert_ne!(real.keys[&2], forged.keys[&2]);
        let grants = vec![
            (1, shared.keys_of(1), real.clone()),
            (2, shared.keys_of(2), forged),
            (3, renewed.clone(), real.clone()),
        ];
        let keys_id = world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document_granting(shared, 3, 2, &real, &grants, Some(&rekey_of(shared, 3, &renewed))),
            AddOptions::default(),
        );
        let batch = shared.signed_batch(
            &real,
            1,
            &shared.keys_of(1),
            vec![upsert("fld_after", &hlc(1))],
            "dev_owner",
        );
        world
            .transport
            .add_document(SyncMessageKind::Batch, batch, AddOptions::default());

        let error = world.engine.pull(context.clone()).await.unwrap_err();
        assert_eq!(error.code, crate::sync::shared::SPACE_KEYS_MISSING_CODE);
        assert_eq!(world.value(CURSOR).as_deref(), Some("0"));
        // The registry and the floor follow the message like on every other device.
        let registry = shared.spaces.registry(SPACE_ID).await.unwrap();
        assert_eq!(registry.member(3).map(|member| member.key_version), Some(2));
        assert_eq!(
            world.stored_json(EPOCH_FLOOR),
            Some(json!({"epoch": 2, "message_id": keys_id}))
        );
        assert!(world.stored_json(SPACE_KEYS_MISSING).is_some());
        assert!(world.applier.batches().is_empty());
        // Pulling again stops at the same message, applying its effect only once.
        let error = world.engine.pull(context.clone()).await.unwrap_err();
        assert_eq!(error.code, crate::sync::shared::SPACE_KEYS_MISSING_CODE);
        assert_eq!(shared.spaces.effects.lock().len(), 1);

        // The owner's "Reparar acceso": epoch 3, its keyring carries the real epoch 2 key.
        let repaired = world.crypto.rotate_keyring(&real).unwrap();
        let repair_grants = vec![
            (1, shared.keys_of(1), repaired.clone()),
            (2, shared.keys_of(2), repaired.clone()),
            (3, renewed.clone(), repaired.clone()),
        ];
        world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document_granting(shared, 1, 3, &repaired, &repair_grants, None),
            AddOptions::default(),
        );
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring.keys[&2], real.keys[&2]);
        assert_eq!(context.keyring.current_epoch, 3);
        assert_eq!(world.stored_json(SPACE_KEYS_MISSING), None);
        assert_eq!(
            world.applier.batches().len(),
            1,
            "the batch sealed at epoch 2 is applied"
        );
        assert_eq!(world.stored_json(EPOCH_FLOOR).unwrap()["epoch"], json!(3));
    }

    #[tokio::test]
    async fn pending_member_keys_become_current_when_their_rekey_is_applied() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let renewed = shared.crypto.generate_member_keys(2);
        shared
            .spaces
            .add_pending_member_keys(
                SPACE_ID,
                // Another device of this person re-keyed at once: its candidate comes first here.
                &[shared.crypto.generate_member_keys(2), renewed.clone()]
                    .map(|keys| PendingMemberKeys { epoch: 2, keys }),
            )
            .await
            .unwrap();
        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let mut granted = grantees(shared, &[1, 3]);
        granted.push((2, renewed.clone()));
        world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document(
                shared,
                2,
                2,
                &rotated,
                &granted,
                &[],
                Some(&rekey_of(shared, 2, &renewed)),
            ),
            AddOptions::default(),
        );
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring.current_epoch, 2);
        assert_eq!(context.member.unwrap().keys(), renewed);
        assert!(shared.spaces.pending_member_keys(SPACE_ID).await.unwrap().is_empty());

        // Pending keys for an epoch another message took are dropped.
        let other = shared.crypto.generate_member_keys(3);
        let pending = PendingMemberKeys { epoch: 3, keys: other };
        shared
            .spaces
            .add_pending_member_keys(SPACE_ID, &[pending])
            .await
            .unwrap();
        let next = world.crypto.rotate_keyring(&rotated).unwrap();
        let mut granted = grantees(shared, &[1, 3]);
        granted.push((2, renewed));
        world.transport.add_document(
            SyncMessageKind::Keys,
            keys_document(shared, 1, 3, &next, &granted, &[], None),
            AddOptions::default(),
        );
        world.engine.pull(world.context().await).await.unwrap();
        assert!(shared.spaces.pending_member_keys(SPACE_ID).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_owner_snapshot_waits_until_its_keyring_reaches_the_channel_epoch() {
        let world = shared_world(1);
        let context = world.engine.prepare(world.context().await).await.unwrap();
        world.engine.pull(context.clone()).await.unwrap();
        world
            .state
            .put(EPOCH_FLOOR, &json!({"epoch": 2, "message_id": 1}).to_string());
        let posts = world.transport.posted().len();
        assert!(!world.engine.maybe_snapshot(&context, true).await.unwrap());
        assert_eq!(world.transport.posted().len(), posts);
        world
            .state
            .put(EPOCH_FLOOR, &json!({"epoch": 1, "message_id": 1}).to_string());
        assert!(world.engine.maybe_snapshot(&context, true).await.unwrap());
    }

    /// The owner's device (1), with members 2 and 3.
    fn owner_world() -> EngineWorld {
        EngineWorld::new(WorldOptions {
            shared: Some(SharedOptions {
                me: 1,
                others: vec![2, 3],
                ..SharedOptions::default()
            }),
            ..WorldOptions::default()
        })
    }

    fn post_keys(world: &EngineWorld, document: Vec<u8>) -> i64 {
        world
            .transport
            .add_document(SyncMessageKind::Keys, document, AddOptions::default())
    }

    fn post_folder(world: &EngineWorld, keyring: &VaultKeyring, user_id: i64, folder: &str, counter: i64) -> i64 {
        let shared = world.shared();
        let batch = shared.signed_batch(
            keyring,
            user_id,
            &shared.keys_of(user_id),
            vec![upsert(folder, &hlc(counter))],
            "dev_other",
        );
        world
            .transport
            .add_document(SyncMessageKind::Batch, batch, AddOptions::default())
    }

    /// The owner's plain keys message: `keyring` for everyone at their registered keys.
    fn owner_keys(world: &EngineWorld, epoch: i64, keyring: &VaultKeyring) -> Vec<u8> {
        let shared = world.shared();
        keys_document(shared, 1, epoch, keyring, &grantees(shared, &[1, 2, 3]), &[], None)
    }

    /// Member 3 re-keys at epoch 2 with a key this person (2) is not given. Returns `(3's new keys, message id)`.
    fn post_bad_rekey(world: &EngineWorld) -> (MemberKeys, i64) {
        let shared = world.shared();
        let renewed = shared.crypto.generate_member_keys(2);
        let real = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let forged = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let grants = [
            (1, shared.keys_of(1), forged.clone()),
            (2, shared.keys_of(2), forged),
            (3, renewed.clone(), real.clone()),
        ];
        let document = keys_document_granting(shared, 3, 2, &real, &grants, Some(&rekey_of(shared, 3, &renewed)));
        (renewed, post_keys(world, document))
    }

    /// The owner's repair at epoch 3, without a key for epoch 2.
    fn repair_keyring(world: &EngineWorld) -> VaultKeyring {
        let next = world
            .crypto
            .rotate_keyring(&world.crypto.rotate_keyring(&world.keyring).unwrap())
            .unwrap();
        let keys = next.keys.into_iter().filter(|(epoch, _)| *epoch != 2).collect();
        VaultKeyring::new(SPACE_ID.to_string(), 3, keys).unwrap()
    }

    fn repair_document(world: &EngineWorld, renewed: &MemberKeys, keyring: &VaultKeyring) -> Vec<u8> {
        let shared = world.shared();
        let grants = [
            (1, shared.keys_of(1), keyring.clone()),
            (2, shared.keys_of(2), keyring.clone()),
            (3, renewed.clone(), keyring.clone()),
        ];
        keys_document_granting(shared, 1, 3, keyring, &grants, None)
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Change {
        OwnRekey,
        RepairedBadEpoch,
        Removal,
    }

    #[tokio::test]
    async fn a_crash_at_any_write_of_a_keys_message_is_finished_by_the_next_pull() {
        for change in [Change::OwnRekey, Change::RepairedBadEpoch, Change::Removal] {
            for crash_after in 0.. {
                let world = shared_world(2);
                let shared = world.shared();
                let context = world.engine.prepare(world.context().await).await.unwrap();
                let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
                let renewed = shared.crypto.generate_member_keys(2);
                match change {
                    Change::OwnRekey => {
                        let pending = PendingMemberKeys {
                            epoch: 2,
                            keys: renewed.clone(),
                        };
                        shared
                            .spaces
                            .add_pending_member_keys(SPACE_ID, &[pending])
                            .await
                            .unwrap();
                        let mut granted = grantees(shared, &[1, 3]);
                        granted.push((2, renewed.clone()));
                        let rekey = rekey_of(shared, 2, &renewed);
                        post_keys(
                            &world,
                            keys_document(shared, 2, 2, &rotated, &granted, &[], Some(&rekey)),
                        );
                    }
                    Change::RepairedBadEpoch => {
                        let (other, _) = post_bad_rekey(&world);
                        let keyring = repair_keyring(&world);
                        post_keys(&world, repair_document(&world, &other, &keyring));
                    }
                    Change::Removal => {
                        let others = grantees(shared, &[1, 3]);
                        post_keys(&world, keys_document(shared, 1, 2, &rotated, &others, &[2], None));
                    }
                }
                world.state.faults.crash_after(crash_after);
                let crashed = world.engine.pull(context.clone()).await.is_err();
                let finished = world.state.faults.disarm();
                assert_ne!(crashed, finished);

                // The process restarts: only what was stored counts.
                let context = shared.spaces.context.lock().clone().unwrap_or(context);
                let (context, result) = world.engine.pull(context).await.unwrap();
                let at = format!("{change:?} after {crash_after} writes");
                assert_eq!(world.value(SKIPPED_MESSAGES), None, "{at}");
                let registry = shared.spaces.registry(SPACE_ID).await.unwrap();
                let floor = world.stored_json(EPOCH_FLOOR);
                match change {
                    Change::OwnRekey => {
                        assert_eq!(context.keyring, rotated, "{at}");
                        assert_eq!(context.member.unwrap().keys(), renewed, "{at}");
                        assert_eq!(registry.member(2).unwrap().key_version, 2, "{at}");
                        assert_eq!(floor, Some(json!({"epoch": 2, "message_id": 1})), "{at}");
                        assert!(shared.spaces.pending.lock().is_empty(), "{at}");
                        assert!(!shared.membership.calls.lock().is_empty(), "{at}");
                    }
                    Change::RepairedBadEpoch => {
                        assert_eq!(context.keyring.keys.keys().copied().collect::<Vec<_>>(), [1, 3], "{at}");
                        assert_eq!(registry.member(3).unwrap().key_version, 2, "{at}");
                        assert_eq!(floor, Some(json!({"epoch": 3, "message_id": 2})), "{at}");
                        assert_eq!(world.stored_json(SPACE_KEYS_MISSING), None, "{at}");
                    }
                    Change::Removal => {
                        assert!(result.space_removed, "{at}");
                        assert!(!registry.member(2).unwrap().is_active(), "{at}");
                        assert_eq!(shared.spaces.unmounted.lock().len(), 1, "{at}");
                        assert_eq!(shared.membership.calls.lock().len(), 1, "{at}");
                    }
                }
                if finished {
                    assert!(crash_after > 1, "{change:?} has several boundaries");
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn a_deleted_bad_keys_message_is_settled_by_the_owners_repair() {
        let world = owner_world();
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let (renewed, bad) = post_bad_rekey(&world);
        let error = world.engine.pull(context.clone()).await.unwrap_err();
        assert_eq!(error.code, crate::sync::shared::SPACE_KEYS_MISSING_CODE);

        // Gone from the channel, with something else after it: still stopped, nothing passed over.
        world
            .transport
            .delete_sync_messages(&context.layout, &[bad])
            .await
            .unwrap();
        let keyring = repair_keyring(&world);
        let error = world.engine.pull(context.clone()).await.unwrap_err();
        assert_eq!(error.code, crate::sync::shared::SPACE_KEYS_MISSING_CODE);

        post_keys(&world, repair_document(&world, &renewed, &keyring));
        post_folder(&world, &keyring, 2, "fld_repaired", 1);
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(world.stored_json(SPACE_KEYS_MISSING), None);
        assert_eq!(context.keyring, keyring);
        assert_eq!(world.applier.batches().len(), 1);

        // Later keys messages and the owner's snapshots work again.
        let next = world.crypto.rotate_keyring(&keyring).unwrap();
        let mut granted = grantees(shared, &[1, 2]);
        granted.push((3, renewed));
        post_keys(&world, keys_document(shared, 1, 4, &next, &granted, &[], None));
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring.current_epoch, 4);
        assert!(world.engine.maybe_snapshot(&context, true).await.unwrap());
        assert_eq!(world.value(SKIPPED_MESSAGES), None);
    }

    #[tokio::test]
    async fn a_repair_whose_key_is_held_already_settles_the_missing_one_without_a_grant() {
        // This person re-keyed after the bad message (or joined later): the repair's grant is not for their keys, but
        // their other device (or the invitation) gave them the repaired keyring.
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let (renewed, _) = post_bad_rekey(&world);
        let keyring = repair_keyring(&world);
        post_keys(&world, repair_document(&world, &renewed, &keyring));
        shared.spaces.set_member_keys(2, shared.crypto.generate_member_keys(2));
        shared.spaces.context.lock().as_mut().unwrap().keyring = keyring.clone();
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring, keyring);
        assert_eq!(world.stored_json(SPACE_KEYS_MISSING), None);
        assert_eq!(world.stored_json(EPOCH_FLOOR).unwrap()["epoch"], json!(3));
    }

    fn member_op(user_id: i64, counter: i64, fields: Value) -> bento_domain::sync::SyncOperation {
        let mut op = upsert(&user_id.to_string(), &hlc(counter));
        op.entity = SyncEntity::Member;
        op.fields = fields.as_object().cloned().unwrap();
        op
    }

    fn new_member(user_id: i64, keys: &MemberKeys) -> MemberEntry {
        MemberEntry {
            user_id,
            role: SpaceRole::Member,
            sign_pub: FakeSpaceCrypto::sign_pub(keys),
            box_pub: FakeSpaceCrypto::box_pub(keys),
            key_version: 1,
            removed: false,
            left: false,
        }
    }

    #[tokio::test]
    async fn a_member_admitted_below_the_floor_takes_the_owners_grant_and_waits_to_write() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        // This person's own admission has not been applied here (it fell below the floor), but the owner grants them.
        let me = shared.spaces.registry.lock().members.remove(&2).unwrap();
        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
        post_keys(&world, owner_keys(&world, 2, &rotated));
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring, rotated);
        assert_eq!(world.value(SKIPPED_MESSAGES), None);

        // Nobody would accept what they sign yet: it stays in the outbox.
        world.outbox.add(upsert("fld_early", &hlc(1)), None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 0);
        assert_eq!(world.outbox.seqs().len(), 1);
        shared.spaces.registry.lock().members.insert(2, me);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn the_owner_judges_earlier_messages_without_what_it_has_not_sent_yet() {
        // The owner admitted 4 and removed 3 here; a re-key and a batch of member 3 got to the channel first. Every
        // other device accepts both, so the owner's must too.
        for posted in [false, true] {
            let world = owner_world();
            let shared = world.shared();
            let context = world.engine.prepare(world.context().await).await.unwrap();
            let folder = post_folder(&world, &world.keyring, 3, "fld_theirs", 1);
            let renewed = shared.crypto.generate_member_keys(2);
            let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
            let mut granted = grantees(shared, &[1, 2]);
            granted.push((3, renewed.clone()));
            let rekey = rekey_of(shared, 3, &renewed);
            post_keys(
                &world,
                keys_document(shared, 3, 2, &rotated, &granted, &[], Some(&rekey)),
            );
            let keys = shared.crypto.generate_member_keys(1);
            {
                let mut registry = shared.spaces.registry.lock();
                registry.members.insert(4, new_member(4, &keys));
                registry.members.get_mut(&3).unwrap().removed = true;
            }
            let sign_pub = b64url_encode(&FakeSpaceCrypto::sign_pub(&keys));
            world
                .outbox
                .add(member_op(4, 2, json!({"name": "Dora", "sign_pub": sign_pub})), None);
            let removed_at = json!({"removed_at": "2026-03-01T12:00:00+00:00"});
            world.outbox.add(member_op(3, 3, removed_at), None);
            if posted {
                assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 2);
            }
            let (context, _) = world.engine.pull(context).await.unwrap();
            assert_eq!(world.value(SKIPPED_MESSAGES), None, "posted={posted}");
            assert_eq!(context.keyring, rotated);
            assert_eq!(world.applier.batches()[0].message_id, folder);
            // The local change stands, and is sent (again) for the others.
            assert!(!shared.spaces.registry.lock().members[&3].is_active());
            assert_eq!(world.outbox.seqs().len(), 2);
        }
    }

    #[tokio::test]
    async fn a_shared_flush_never_names_an_asset_before_its_own_op() {
        let world = shared_world(2);
        let context = world.engine.prepare(world.context().await).await.unwrap();
        world.engine.pull(context.clone()).await.unwrap();
        let mut asset = upsert("ast_1", &hlc(1));
        asset.entity = SyncEntity::Asset;
        let mut preview = upsert("blb_p", &hlc(2));
        preview.entity = SyncEntity::Blob;
        preview.fields = json!({"asset_id": "ast_1", "kind": "preview"})
            .as_object()
            .cloned()
            .unwrap();
        let mut original = preview.clone();
        original.op_id = "op_original".into();
        original.entity_id = "blb_o".into();
        original.hlc = hlc(3);
        original.fields.insert("kind".into(), json!("original"));

        world.holds.set("ast_1", bento_ports::sync::AssetHoldState::Local);
        world.outbox.add(asset, None);
        world.outbox.add(preview, None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 0);
        world.holds.set("ast_1", bento_ports::sync::AssetHoldState::Remote);
        world.outbox.add(original, None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 3);
        let (_, envelope) = world.transport.posted().last().cloned().unwrap();
        let opened = world
            .shared()
            .crypto
            .open_signed_json(
                &world.keyring,
                SealPurpose::Sync,
                &envelope,
                crate::sync::engine::aad(&context),
                None,
            )
            .unwrap();
        let batch = bento_domain::sync::SyncBatch::from_dict(&opened.payload).unwrap();
        let ids: Vec<&str> = batch.ops.iter().map(|op| op.entity_id.as_str()).collect();
        assert_eq!(ids, ["ast_1", "blb_o", "blb_p"]);
    }

    // Stage 35 (S35-R*) ------------------------------------------------------------------------------------------

    use bento_domain::space_invites::{SpaceKeyShare, key_share_aad};
    use bento_domain::sync_state::{
        OWN_BATCHES, SPACE_EPOCH_GAP, SPACE_LOST_EPOCHS, SPACE_REMOVED_USERS, SPACE_SHARE_EPOCHS,
    };

    use crate::sync::shared::{SPACE_KEYS_MISSING_CODE, epoch_gap};
    use bento_domain::sync_state::{SPACE_OWN_DIGESTS, SPACE_RESERVED_CREATORS};

    /// The owner's snapshot of the channel through `covers`, sealed at the current epoch of `keyring`, and its header.
    fn post_owner_snapshot(world: &EngineWorld, keyring: &VaultKeyring, covers: i64) {
        let shared = world.shared();
        let states = vec![entity_state("fld_snap", json!({"name": "S"}), &[("name", &hlc(0))])];
        let mut payload = snapshot_payload(&SnapshotPayloadInput {
            snapshot_id: "snap_2",
            device_id: "dev_owner",
            vault_id: SPACE_ID,
            covers_through_message_id: covers,
            created_at: start(),
            states: &states,
            secret_states: &[],
            purged: &[],
            attribution: &[],
        });
        payload[crate::sync::shared::CHANNEL_EPOCH_FIELD] = json!(keyring.current_epoch);
        let envelope = shared
            .crypto
            .seal_signed_json(
                keyring,
                SealPurpose::Snapshot,
                &payload,
                SPACE_ID.as_bytes(),
                SPACE_ID,
                1,
                &shared.keys_of(1),
            )
            .unwrap();
        let message_id =
            world
                .transport
                .add_document(SyncMessageKind::Snapshot, envelope.clone(), AddOptions::default());
        let pointer = SpaceSnapshotPointer {
            message_id,
            covers_through_message_id: covers,
            created_at: start(),
            sha256: digest(&envelope),
            epoch: keyring.current_epoch,
        };
        let header = signed_header(shared, 1, Some(&pointer));
        let header_id = world.transport.add_text(SyncMessageKind::Header, &header, false);
        world.transport.set_header_id(header_id);
    }

    async fn delete(world: &EngineWorld, message_id: i64) {
        let layout = world.context().await.layout;
        world
            .transport
            .delete_sync_messages(&layout, &[message_id])
            .await
            .unwrap();
    }

    /// The owner posts epochs 2 and 3; the first message is deleted before this device sees it. Returns the keyring
    /// at epoch 3 and the id of its message.
    async fn post_with_a_deleted_epoch(world: &EngineWorld) -> (VaultKeyring, i64) {
        let second = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let third = world.crypto.rotate_keyring(&second).unwrap();
        let gone = post_keys(world, owner_keys(world, 2, &second));
        let keys_id = post_keys(world, owner_keys(world, 3, &third));
        delete(world, gone).await;
        (third, keys_id)
    }

    #[tokio::test]
    async fn s35_r1_an_owner_signed_gap_stops_the_space_until_the_owners_snapshot() {
        let world = shared_world(2);
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let (third, keys_id) = post_with_a_deleted_epoch(&world).await;
        for _ in 0..2 {
            let error = world.engine.pull(context.clone()).await.unwrap_err();
            assert_eq!(error.code, SPACE_KEYS_MISSING_CODE);
        }
        assert_eq!(last_reason(&world), "epoch");
        assert_eq!(world.value(SKIPPED_MESSAGES).as_deref(), Some("1"), "looked at once");
        assert_eq!(
            world.stored_json(SPACE_EPOCH_GAP),
            Some(json!([{"message_id": keys_id, "epoch": 3, "by": 1, "owner": true}]))
        );
        assert!(epoch_gap(world.state.as_ref()).await.unwrap());
        // Nobody would read what this device sealed with the old key.
        world.outbox.add(upsert("fld_waiting", &hlc(1)), None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 0);

        post_owner_snapshot(&world, &third, keys_id);
        post_folder(&world, &third, 1, "fld_after", 2);
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring, third);
        assert_eq!(world.applier.snapshots().len(), 1);
        assert_eq!(ops_of(&world.applier.batches()), vec!["fld_after"]);
        assert_eq!(world.stored_json(SPACE_EPOCH_GAP), None);
        assert_eq!(
            world.stored_json(EPOCH_FLOOR),
            Some(json!({"epoch": 3, "message_id": keys_id}))
        );
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);
        let (context, _) = world.engine.pull(context).await.unwrap();
        world.engine.pull(context).await.unwrap();
        assert_eq!(world.applier.snapshots().len(), 1, "never again");
    }

    #[tokio::test]
    async fn s35_r1_batches_posted_into_the_gap_are_sent_again() {
        let world = shared_world(2);
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let second = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let third = world.crypto.rotate_keyring(&second).unwrap();
        let gone = post_keys(&world, owner_keys(&world, 2, &second));
        // This device has not seen epoch 2: one batch before the owner's snapshot, one after it.
        world.outbox.add(upsert("fld_early", &hlc(1)), None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);
        let covers = post_keys(&world, owner_keys(&world, 3, &third));
        world.outbox.add(upsert("fld_late", &hlc(2)), None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);
        delete(&world, gone).await;
        post_owner_snapshot(&world, &third, covers);

        let (context, _) = world.engine.pull(context).await.unwrap();
        let queued: Vec<String> = world.outbox.recorded().into_iter().map(|op| op.entity_id).collect();
        assert_eq!(queued, ["fld_early", "fld_late"]);
        assert_eq!(world.stored_json(OWN_BATCHES), Some(json!([])));
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 2);
        let (_, envelope) = world.transport.posted().last().cloned().unwrap();
        assert_eq!(crate::sync::envelope::envelope_epoch(&envelope), Some(3));
    }

    #[tokio::test]
    async fn s35_r1_a_gap_only_a_member_signed_is_a_hint() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let ahead = world
            .crypto
            .rotate_keyring(&world.crypto.rotate_keyring(&world.keyring).unwrap())
            .unwrap();
        post_keys(
            &world,
            keys_document(shared, 3, 3, &ahead, &grantees(shared, &[1, 2, 3]), &[], None),
        );
        // Signed with keys nobody knows: not even that.
        let signed = keys_document(shared, 1, 3, &ahead, &grantees(shared, &[1, 2, 3]), &[], None);
        let mut forged: Value = serde_json::from_slice(&signed).unwrap();
        forged["epoch"] = json!(9);
        post_keys(&world, canonical_json(&forged));
        let (context, _) = world.engine.pull(context).await.unwrap();
        let gaps = world.stored_json(SPACE_EPOCH_GAP).expect("hint");
        assert_eq!(gaps.as_array().unwrap().len(), 1);
        assert_eq!(gaps[0]["owner"], json!(false));
        assert!(!epoch_gap(world.state.as_ref()).await.unwrap());
        world.outbox.add(upsert("fld_mine", &hlc(1)), None);
        assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);
        // The epochs arrive after all: the hint goes.
        let second = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let third = world.crypto.rotate_keyring(&second).unwrap();
        post_keys(&world, owner_keys(&world, 2, &second));
        post_keys(&world, owner_keys(&world, 3, &third));
        world.engine.pull(context).await.unwrap();
        assert_eq!(world.stored_json(SPACE_EPOCH_GAP), None);
        assert!(world.applier.snapshots().is_empty());
    }

    #[tokio::test]
    async fn s35_r1_a_crash_while_starting_again_is_finished_by_the_next_pull() {
        for crash_after in 0.. {
            let world = shared_world(2);
            let context = world.engine.prepare(world.context().await).await.unwrap();
            let (third, keys_id) = post_with_a_deleted_epoch(&world).await;
            post_owner_snapshot(&world, &third, keys_id);
            world.state.faults.crash_after(crash_after);
            let crashed = world.engine.pull(context).await.is_err();
            let finished = world.state.faults.disarm();
            assert_ne!(crashed, finished);
            let (context, _) = world.engine.pull(world.context().await).await.unwrap();
            assert_eq!(context.keyring, third, "after {crash_after} writes");
            assert_eq!(world.stored_json(SPACE_EPOCH_GAP), None);
            assert_eq!(world.stored_json(EPOCH_FLOOR).unwrap()["epoch"], json!(3));
            assert!(!world.applier.snapshots().is_empty());
            if finished {
                break;
            }
        }
    }

    fn share_of(world: &EngineWorld, epoch: i64, key: &[u8], users: &[i64]) -> Vec<u8> {
        let shared = world.shared();
        let shares = users
            .iter()
            .map(|user_id| {
                let sealed = shared
                    .crypto
                    .seal_for_member(
                        &FakeSpaceCrypto::box_pub(&shared.keys_of(*user_id)),
                        key,
                        &key_share_aad(SPACE_ID, epoch),
                    )
                    .unwrap();
                (*user_id, (1, sealed))
            })
            .collect();
        SpaceKeyShare {
            space_id: SPACE_ID.into(),
            epoch,
            sender_user_id: 3,
            shares,
        }
        .to_bytes()
    }

    #[tokio::test]
    async fn s35_r2_a_lost_key_is_taken_from_a_share_and_its_batches_are_applied() {
        let world = owner_world();
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        // Member 3 re-keys at epoch 2 and gives the owner another key than the one it commits to.
        let renewed = shared.crypto.generate_member_keys(2);
        let real = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let forged = world.crypto.rotate_keyring(&world.keyring).unwrap();
        let grants = [
            (1, shared.keys_of(1), forged.clone()),
            (2, shared.keys_of(2), real.clone()),
            (3, renewed.clone(), real.clone()),
        ];
        let rekey = rekey_of(shared, 3, &renewed);
        let bad = post_keys(
            &world,
            keys_document_granting(shared, 3, 2, &real, &grants, Some(&rekey)),
        );
        let lost = post_folder(&world, &real, 2, "fld_lost", 1);
        let keyring = repair_keyring(&world);
        post_keys(&world, repair_document(&world, &renewed, &keyring));
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert!(world.applier.batches().is_empty());
        assert_eq!(
            world.stored_json(SPACE_LOST_EPOCHS).unwrap()[0]["message_id"],
            json!(bad)
        );
        let skipped = world.value(SKIPPED_MESSAGES);

        let post_share = |key: &[u8]| {
            let document = share_of(&world, 2, key, &[1, 2]);
            world
                .transport
                .add_document(SyncMessageKind::Invite, document, AddOptions::default());
        };
        // Not the key that message committed to.
        post_share(&forged.keys[&2]);
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert!(!context.keyring.keys.contains_key(&2));
        // One that says it is for keys this person will never have: whatever comes after it still counts.
        let mut made_up = SpaceKeyShare::parse(&share_of(&world, 2, &forged.keys[&2], &[1])).unwrap();
        made_up.shares.get_mut(&1).unwrap().0 = i64::MAX;
        world
            .transport
            .add_document(SyncMessageKind::Invite, made_up.to_bytes(), AddOptions::default());
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert!(!context.keyring.keys.contains_key(&2));
        post_share(&real.keys[&2]);
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring.keys[&2], real.keys[&2]);
        assert_eq!(context.keyring.current_epoch, 3);
        let batches = world.applier.batches();
        assert_eq!((batches.len(), batches[0].message_id), (1, lost));
        assert_eq!(world.stored_json(SPACE_LOST_EPOCHS), None);
        assert_eq!(
            world.value(SKIPPED_MESSAGES),
            skipped,
            "nothing is refused on the way back"
        );
        assert_eq!(world.stored_json(EPOCH_FLOOR).unwrap()["epoch"], json!(3));
    }

    #[tokio::test]
    async fn s35_r2_whoever_holds_a_key_the_repair_lacks_shares_it_once() {
        for posted_already in [false, true] {
            let world = shared_world(2);
            let shared = world.shared();
            let context = world.engine.prepare(world.context().await).await.unwrap();
            let renewed = shared.crypto.generate_member_keys(2);
            let real = world.crypto.rotate_keyring(&world.keyring).unwrap();
            let grants = [
                (1, shared.keys_of(1), real.clone()),
                (2, shared.keys_of(2), real.clone()),
                (3, renewed.clone(), real.clone()),
            ];
            let rekey = rekey_of(shared, 3, &renewed);
            post_keys(
                &world,
                keys_document_granting(shared, 3, 2, &real, &grants, Some(&rekey)),
            );
            let keyring = repair_keyring(&world);
            post_keys(&world, repair_document(&world, &renewed, &keyring));
            if posted_already {
                let document = share_of(&world, 2, &real.keys[&2], &[1, 2]);
                world
                    .transport
                    .add_document(SyncMessageKind::Invite, document, AddOptions::default());
            }
            let (context, _) = world.engine.pull(context).await.unwrap();
            world.engine.pull(context).await.unwrap();
            assert_eq!(world.stored_json(SPACE_SHARE_EPOCHS), None);
            let posted = world.transport.posted();
            assert_eq!(posted.len(), usize::from(!posted_already));
            if let Some((kind, document)) = posted.first() {
                assert_eq!(*kind, SyncMessageKind::Invite);
                let share = SpaceKeyShare::parse(document).unwrap();
                assert_eq!(share.shares.keys().copied().collect::<Vec<_>>(), [1, 2, 3]);
                let (version, sealed) = &share.shares[&3];
                let aad = key_share_aad(SPACE_ID, 2);
                assert_eq!(*version, 2);
                assert_eq!(
                    shared.crypto.open_for_member(&renewed, sealed, &aad).unwrap(),
                    real.keys[&2]
                );
            }
        }
    }

    #[tokio::test]
    async fn s35_r3_the_missing_key_marker_names_who_sent_the_bad_message() {
        let world = owner_world();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        post_bad_rekey(&world);
        world.engine.pull(context).await.unwrap_err();
        assert_eq!(world.engine.keys_missing().await.unwrap().unwrap().sender, Some(3));
        // A marker an earlier build stored has no sender.
        let mut marker = world.stored_json(SPACE_KEYS_MISSING).unwrap();
        marker.as_object_mut().unwrap().remove("sender").unwrap();
        world.state.put(SPACE_KEYS_MISSING, &marker.to_string());
        let missing = world.engine.keys_missing().await.unwrap().unwrap();
        assert_eq!((missing.epoch, missing.sender), (2, None));
    }

    #[tokio::test]
    async fn s35_r6_a_later_grant_with_the_owners_next_key_lets_the_pull_go_on() {
        // This person has no grant they can open in the bad message nor in its repair, only in a later one.
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let (renewed, _) = post_bad_rekey(&world);
        let keyring = repair_keyring(&world);
        let others = [
            (1, shared.keys_of(1), keyring.clone()),
            (2, shared.keys_of(2), world.keyring.clone()),
            (3, renewed.clone(), keyring.clone()),
        ];
        post_keys(&world, keys_document_granting(shared, 1, 3, &keyring, &others, None));
        let error = world.engine.pull(context.clone()).await.unwrap_err();
        assert_eq!(error.code, SPACE_KEYS_MISSING_CODE);

        let next = world.crypto.rotate_keyring(&keyring).unwrap();
        let mut granted = grantees(shared, &[1, 2]);
        granted.push((3, renewed));
        post_keys(&world, keys_document(shared, 1, 4, &next, &granted, &[], None));
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(context.keyring, next);
        assert_eq!(world.stored_json(SPACE_KEYS_MISSING), None);
        assert_eq!(world.stored_json(EPOCH_FLOOR).unwrap()["epoch"], json!(4));
    }

    #[tokio::test]
    async fn s35_r7_an_accepted_removal_is_recorded_with_its_epoch() {
        let world = owner_world();
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let second = world.crypto.rotate_keyring(&world.keyring).unwrap();
        // Another message took epoch 2: the removal posted for it is refused and nothing says it was done.
        post_keys(&world, owner_keys(&world, 2, &second));
        let others = grantees(shared, &[1, 2]);
        post_keys(&world, keys_document(shared, 1, 2, &second, &others, &[3], None));
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(world.stored_json(SPACE_REMOVED_USERS), None);
        let third = world.crypto.rotate_keyring(&second).unwrap();
        post_keys(&world, keys_document(shared, 1, 3, &third, &others, &[3], None));
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(world.stored_json(SPACE_REMOVED_USERS), Some(json!({"3": 3})));
        let fourth = world.crypto.rotate_keyring(&third).unwrap();
        post_keys(
            &world,
            keys_document(shared, 1, 4, &fourth, &grantees(shared, &[1]), &[2], None),
        );
        world.engine.pull(context).await.unwrap();
        assert_eq!(world.stored_json(SPACE_REMOVED_USERS), Some(json!({"2": 4, "3": 3})));
    }

    #[tokio::test]
    async fn s35_r8_a_deleted_own_batch_or_snapshot_does_not_fail_every_pull() {
        let world = owner_world();
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        // Refused by the registry as it is now, so the owner's unread batches are looked at; the first one is gone.
        let folder = post_folder(&world, &world.keyring, 3, "fld_theirs", 1);
        world.outbox.add(upsert("fld_mine", &hlc(2)), None);
        world.engine.flush(&context, true, None).await.unwrap();
        delete(&world, world.transport.max_message_id()).await;
        shared.spaces.registry.lock().members.get_mut(&3).unwrap().removed = true;
        let removed_at = json!({"removed_at": "2026-03-01T12:00:00+00:00"});
        world.outbox.add(member_op(3, 3, removed_at), None);
        world.engine.pull(context).await.unwrap();
        assert_eq!(world.applier.batches()[0].message_id, folder);

        // A header whose snapshot message is gone: replay from the first message.
        let world = shared_world(2);
        post_owner_snapshot(&world, &world.keyring, 0);
        delete(&world, 1).await;
        let context = world.engine.prepare(world.context().await).await.unwrap();
        assert!(world.applier.snapshots().is_empty());
        assert_eq!(world.value(CURSOR).as_deref(), Some("0"));
        assert_eq!(last_reason(&world), "sync_message_missing");
        world.engine.pull(context).await.unwrap();
        assert!(world.applier.snapshots().is_empty());
    }

    #[tokio::test]
    async fn s35_r9_nobody_takes_over_what_a_batch_below_the_floor_creates() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
        post_keys(&world, owner_keys(&world, 2, &rotated));
        let created = |id: &str, counter: i64| {
            let fields = json!({"filename": "a.jpg", "created_at": "2026-01-01T00:00:00+00:00"});
            upsert_of(SyncEntity::Asset, id, &hlc(counter), fields, PEER)
        };
        let post = |keyring: &VaultKeyring, user_id: i64, ops: Vec<bento_domain::sync::SyncOperation>| {
            let batch = shared.signed_batch(keyring, user_id, &shared.keys_of(user_id), ops, "dev_x");
            world
                .transport
                .add_document(SyncMessageKind::Batch, batch, AddOptions::default())
        };
        // An item that is in the space already cannot be claimed this way.
        *world.snapshots.attribution_rows.lock() = vec![AttributionRow {
            entity: SyncEntity::Asset,
            entity_id: "ast_known".into(),
            added_by: Some(1),
            deleted_by: None,
        }];
        // The owner's batch lands below the floor; member 3 reads it and posts the same asset first.
        post(&world.keyring, 1, vec![created("ast_1", 1), created("ast_known", 1)]);
        let blob = upsert_of(
            SyncEntity::Blob,
            "blb_1",
            &hlc(3),
            json!({"asset_id": "ast_1", "kind": "original"}),
            PEER,
        );
        post(&rotated, 3, vec![created("ast_1", 2), blob, created("ast_3", 2)]);
        let (context, _) = world.engine.pull(context).await.unwrap();
        assert_eq!(last_reason(&world), "below_epoch_floor");
        assert_eq!(ops_of(&world.applier.batches()), vec!["ast_3"]);
        assert_eq!(world.value(SKIPPED_OPS).as_deref(), Some("2"));
        assert_eq!(
            world.stored_json(SPACE_RESERVED_CREATORS),
            Some(json!({"asset:ast_1": 1}))
        );

        // Its author sends it again, and from then on everybody may edit it as usual.
        post(&rotated, 1, vec![created("ast_1", 1)]);
        let edit = upsert_of(SyncEntity::Asset, "ast_1", &hlc(4), json!({"filename": "b.jpg"}), PEER);
        post(&rotated, 3, vec![edit]);
        world.engine.pull(context).await.unwrap();
        let batches = world.applier.batches();
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[1].sender.as_deref(), Some("1"));
        assert_eq!(world.stored_json(SPACE_RESERVED_CREATORS), None);
    }

    #[tokio::test]
    async fn an_own_batch_names_this_person_where_it_stands_in_the_channel() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
        post_keys(&world, owner_keys(&world, 2, &rotated));
        let created = |id: &str, counter: i64| {
            let fields = json!({"name": "Fotos", "created_at": "2026-01-01T00:00:00+00:00"});
            upsert_of(SyncEntity::Folder, id, &hlc(counter), fields, PEER)
        };
        // Member 3 created the first folder in a batch nobody applies: it stays theirs until they send it again.
        let below = shared.signed_batch(
            &world.keyring,
            3,
            &shared.keys_of(3),
            vec![created("fld_theirs", 1)],
            "dev_x",
        );
        world
            .transport
            .add_document(SyncMessageKind::Batch, below, AddOptions::default());
        let (context, _) = world.engine.pull(context).await.unwrap();

        world.outbox.add(created("fld_theirs", 2), None);
        world.outbox.add(created("fld_mine", 3), None);
        world.engine.flush(&context, true, None).await.unwrap();
        // Somebody else's batch may be in the channel already, so posting decides nothing.
        assert!(world.applier.own_creations.lock().is_empty());
        world.engine.pull(context).await.unwrap();
        assert_eq!(*world.applier.own_creations.lock(), vec![(2, "fld_mine".to_string())]);
        assert!(world.applier.batches().is_empty());
        assert_eq!(
            world.stored_json(SPACE_RESERVED_CREATORS),
            Some(json!({"folder:fld_theirs": 3}))
        );
    }

    #[tokio::test]
    async fn a_document_put_in_the_place_of_an_own_batch_is_never_signed_again() {
        for below_floor in [true, false] {
            // Without its digest (posted by an earlier version) the signature decides.
            for remembered in [true, false] {
                for genuine in [true, false] {
                    let case = format!("below {below_floor} remembered {remembered} genuine {genuine}");
                    let world = shared_world(2);
                    let shared = world.shared();
                    let context = world.engine.prepare(world.context().await).await.unwrap();
                    if below_floor {
                        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
                        post_keys(&world, owner_keys(&world, 2, &rotated));
                    }
                    world.outbox.add(upsert("fld_mine", &hlc(1)), None);
                    assert_eq!(world.engine.flush(&context, true, None).await.unwrap(), 1);
                    let own = world.stored_json(OWN_BATCHES).unwrap()[0].as_i64().unwrap();
                    if !remembered {
                        world.state.remove(SPACE_OWN_DIGESTS);
                    }
                    if !genuine {
                        // Whoever holds the epoch key can write this person's names, but not sign for them.
                        let forged = shared.signed_batch(
                            &world.keyring,
                            2,
                            &shared.keys_of(3),
                            vec![upsert("fld_forged", &hlc(2))],
                            &world.device_id(),
                        );
                        world.transport.replace_document(own, forged);
                    }

                    world.engine.pull(context).await.unwrap();

                    let queued: Vec<String> = world.outbox.recorded().into_iter().map(|op| op.entity_id).collect();
                    if genuine && below_floor {
                        assert_eq!(queued, ["fld_mine"], "{case}");
                    } else {
                        assert!(queued.is_empty(), "{case}");
                    }
                    if !genuine {
                        assert_eq!(last_reason(&world), "signature", "{case}");
                    }
                    assert!(world.applier.batches().is_empty(), "{case}");
                }
            }
        }
    }

    #[tokio::test]
    async fn nobody_uses_up_the_reservations_of_the_others() {
        let world = shared_world(2);
        let shared = world.shared();
        let context = world.engine.prepare(world.context().await).await.unwrap();
        let rotated = world.crypto.rotate_keyring(&world.keyring).unwrap();
        post_keys(&world, owner_keys(&world, 2, &rotated));
        let created = |id: String| {
            let fields = json!({"name": "Fotos", "created_at": "2026-01-01T00:00:00+00:00"});
            upsert_of(SyncEntity::Folder, &id, &hlc(1), fields, PEER)
        };
        let post = |user_id: i64, ops: Vec<bento_domain::sync::SyncOperation>| {
            let batch = shared.signed_batch(&world.keyring, user_id, &shared.keys_of(user_id), ops, "dev_x");
            world
                .transport
                .add_document(SyncMessageKind::Batch, batch, AddOptions::default());
        };
        post(3, (0..2_100).map(|index| created(format!("fld_{index:05}"))).collect());
        post(1, vec![created("fld_owner".to_string())]);

        let (context, _) = world.engine.pull(context).await.unwrap();

        let reserved = world.stored_json(SPACE_RESERVED_CREATORS).unwrap();
        let reserved = reserved.as_object().unwrap();
        assert_eq!(reserved.len(), 2_001);
        assert_eq!(reserved["folder:fld_owner"], json!(1));

        // What was kept for somebody goes with them.
        let third = world.crypto.rotate_keyring(&rotated).unwrap();
        post_keys(
            &world,
            keys_document(shared, 1, 3, &third, &grantees(shared, &[1, 2]), &[3], None),
        );
        world.engine.pull(context).await.unwrap();
        assert_eq!(
            world.stored_json(SPACE_RESERVED_CREATORS),
            Some(json!({"folder:fld_owner": 1}))
        );
    }
}
