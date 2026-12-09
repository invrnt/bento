//! Bounded clocks and registry rules of the sync apply path (architecture § Operations, § Devices).
//!
//! A peer holding the vault keys can send any op; these rules keep one op from freezing an entity forever, from
//! rewriting the device registry that key grants trust, or from failing this device's own writes.
//!
//! Apply and registry tests. The domain tests live
//! in `bento-domain/src/sync.rs`; `trusted_states` is covered in `bento-application/src/sync/snapshot.rs`.

mod sync_db_support;

use std::collections::BTreeMap;

use bento_adapters::repositories::SQLiteFolderRepository;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::sync::mapping::format_datetime;
use bento_adapters::sync::{SQLiteHlcSource, SQLiteSyncApplier, install_change_capture_with};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{Hlc, MAX_CLOCK_SKEW_MS, SyncEntity, SyncOpKind, SyncOperation};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::FolderRepositoryPort;
use bento_ports::sync::EntityState;
use chrono::Duration;
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use sync_db_support::*;

const LOCAL: &str = "dev_local";
const PEER: &str = "dev_peer";
const POISON: &str = "9999999999999999-999999-dev_zzzz";

fn now_ms() -> i64 {
    NOW.timestamp_millis()
}

fn iso() -> String {
    format_datetime(&NOW)
}

fn hlc_at(offset_ms: i64, counter: i64, device: &str) -> String {
    format!("{:016}-{counter:06}-{device}", now_ms() + offset_ms)
}

fn hlc(offset_ms: i64) -> String {
    hlc_at(offset_ms, 0, PEER)
}

fn op(entity: SyncEntity, entity_id: &str, at: &str, fields: Value) -> SyncOperation {
    SyncOperation {
        op_id: format!("op-{entity_id}-{at}"),
        hlc: at.to_string(),
        device_id: at.rsplit('-').next().unwrap().to_string(),
        entity,
        entity_id: entity_id.to_string(),
        kind: SyncOpKind::Upsert,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

fn purge(entity: SyncEntity, entity_id: &str, at: &str) -> SyncOperation {
    SyncOperation {
        kind: SyncOpKind::Purge,
        ..op(entity, entity_id, at, json!({}))
    }
}

fn folder_fields() -> Value {
    json!({"name": "Docs", "parent_id": null, "created_at": iso(), "deleted_at": null})
}

fn setup() -> TestDb {
    let test = TestDb::new();
    install_change_capture_with(&test.db, fixed_ms(now_ms()), fixed_now());
    set_capture(&test.db, LOCAL);
    test
}

fn applier(test: &TestDb) -> SQLiteSyncApplier {
    SQLiteSyncApplier::with_clock(
        test.db.clone(),
        PERSONAL_SPACE_ID,
        None,
        None,
        fixed_ms(now_ms()),
        fixed_now(),
    )
}

async fn apply_as(test: &TestDb, operations: &[SyncOperation], sender: &str) -> i64 {
    applier(test)
        .apply_batch_from(
            &format!("batch-{}", operations[0].op_id),
            1,
            operations,
            Some(sender),
            None,
        )
        .await
        .unwrap()
}

async fn apply(test: &TestDb, operations: &[SyncOperation]) -> i64 {
    apply_as(test, operations, PEER).await
}

fn clock_of(test: &TestDb, entity: SyncEntity, entity_id: &str, field: &str) -> Option<String> {
    test.strings(&format!(
        "SELECT hlc FROM sync_field_clocks WHERE space_id = 'personal' AND entity = '{}' AND entity_id = '{entity_id}' \
         AND field = '{field}'",
        entity.as_str()
    ))
    .into_iter()
    .next()
}

/// A clock stored before remote clocks were bounded.
fn poison_clock(test: &TestDb, entity: SyncEntity, entity_id: &str, field: &str) {
    let changed = test.conn(|conn| {
        conn.execute(
            "UPDATE sync_field_clocks SET hlc = ? WHERE space_id = 'personal' AND entity = ? AND entity_id = ? \
             AND field = ?",
            [POISON, entity.as_str(), entity_id, field],
        )
        .unwrap()
    });
    assert_eq!(changed, 1);
}

fn state_value(test: &TestDb, key: &str) -> Option<String> {
    test.strings(&format!("SELECT value FROM sync_state WHERE key = '{key}'"))
        .into_iter()
        .next()
}

fn folder_name(test: &TestDb, folder_id: &str) -> String {
    test.strings(&format!("SELECT name FROM folders WHERE id = '{folder_id}'"))
        .into_iter()
        .next()
        .unwrap()
}

fn space_state(test: &TestDb, key: &str, value: &str) {
    test.conn(|conn| {
        conn.execute(
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) VALUES ('personal', ?, ?, ?)",
            [key, value, &now_text()],
        )
        .unwrap()
    });
}

// Apply

#[tokio::test]
async fn ops_ahead_of_the_local_clock_are_skipped_without_moving_any_clock() {
    let test = setup();
    apply(&test, &[op(SyncEntity::Folder, "folder_1", &hlc(0), folder_fields())]).await;
    assert_eq!(
        apply(
            &test,
            &[op(SyncEntity::Folder, "folder_1", POISON, json!({"name": "Congelada"}))]
        )
        .await,
        0
    );
    assert_eq!(
        apply(
            &test,
            &[op(SyncEntity::Folder, "folder_1", &hlc(10), json!({"name": "Papeles"}))]
        )
        .await,
        1
    );
    assert_eq!(folder_name(&test, "folder_1"), "Papeles");
    let last = state_value(&test, "last_hlc").unwrap();
    assert!(last < hlc(MAX_CLOCK_SKEW_MS), "{last}");
}

#[tokio::test]
async fn a_poisoned_stored_clock_is_repaired_by_the_next_genuine_op() {
    let test = setup();
    apply(&test, &[op(SyncEntity::Folder, "folder_1", &hlc(0), folder_fields())]).await;
    poison_clock(&test, SyncEntity::Folder, "folder_1", "name");

    assert_eq!(
        apply(
            &test,
            &[op(
                SyncEntity::Folder,
                "folder_1",
                &hlc(5),
                json!({"name": "Recuperada"})
            )]
        )
        .await,
        1
    );
    assert_eq!(clock_of(&test, SyncEntity::Folder, "folder_1", "name"), Some(hlc(5)));
    assert_eq!(folder_name(&test, "folder_1"), "Recuperada");
}

#[tokio::test]
async fn local_writes_never_fail_on_a_poisoned_clock_and_repair_it() {
    let test = setup();
    apply(&test, &[op(SyncEntity::Folder, "folder_1", &hlc(0), folder_fields())]).await;
    poison_clock(&test, SyncEntity::Folder, "folder_1", "name");
    // 17 digits: what an overflowing `_bump` used to store.
    test.conn(|conn| {
        conn.execute(
            "UPDATE sync_state SET value = ? WHERE key = 'last_hlc'",
            [format!("{}-000000-{LOCAL}", 10_i64.pow(16))],
        )
        .unwrap()
    });

    let folders = SQLiteFolderRepository::new(test.db.clone());
    let folder = folders.get("folder_1").await.unwrap().unwrap();
    folders
        .save(&folder.rename("Local", *NOW + Duration::seconds(1)).unwrap())
        .await
        .unwrap();

    let outbox = test.strings("SELECT hlc FROM sync_outbox");
    assert_eq!(outbox.len(), 1);
    let outbox = outbox[0].clone();
    assert_eq!(Hlc::parse(&outbox).unwrap().physical_ms, now_ms());
    assert!(outbox.ends_with(LOCAL));
    assert_eq!(
        clock_of(&test, SyncEntity::Folder, "folder_1", "name"),
        Some(outbox.clone())
    );
    assert_eq!(state_value(&test, "last_hlc"), Some(outbox.clone()));
    let next = SQLiteHlcSource::with_clock(test.db.clone(), fixed_ms(now_ms()), fixed_now())
        .next()
        .await
        .unwrap();
    assert!(next > outbox);
}

#[tokio::test]
async fn snapshot_states_with_untrusted_clocks_are_not_applied() {
    let test = setup();
    let states = vec![EntityState {
        entity: SyncEntity::Folder,
        entity_id: "folder_1".into(),
        fields: folder_fields().as_object().cloned().unwrap(),
        clocks: BTreeMap::from([
            ("name".to_string(), POISON.to_string()),
            ("created_at".to_string(), hlc(0)),
        ]),
    }];
    applier(&test)
        .apply_snapshot(
            stream::iter(states.into_iter().map(Ok)).boxed(),
            &[("folder".into(), "folder_9".into(), POISON.into())],
            None,
        )
        .await
        .unwrap();

    assert_eq!(clock_of(&test, SyncEntity::Folder, "folder_1", "name"), None);
    assert_eq!(
        clock_of(&test, SyncEntity::Folder, "folder_1", "created_at"),
        Some(hlc(0))
    );
    // No tombstone was recorded.
    assert!(apply(&test, &[op(SyncEntity::Folder, "folder_9", &hlc(1), folder_fields())]).await > 0);
}

// Device registry

fn device_fields(public_key: &str, overrides: Value) -> Value {
    let mut fields = json!({
        "name": "Teléfono",
        "platform": "linux",
        "public_key": public_key,
        "telegram_auth_hash": null,
        "added_at": iso(),
        "removed_at": null,
    });
    for (key, value) in overrides.as_object().unwrap() {
        fields[key] = value.clone();
    }
    fields
}

/// (name, public_key, is_current, removed_at) of a device row.
fn device_row(test: &TestDb, device_id: &str) -> Option<(String, String, bool, Option<String>)> {
    test.conn(|conn| {
        conn.query_row(
            "SELECT name, public_key, is_current, removed_at FROM devices WHERE id = ?",
            [device_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .ok()
    })
}

#[tokio::test]
async fn device_public_keys_are_write_once() {
    let test = setup();
    apply(
        &test,
        &[op(
            SyncEntity::Device,
            "dev_phone",
            &hlc(0),
            device_fields("a2V5", json!({})),
        )],
    )
    .await;
    apply(
        &test,
        &[op(
            SyncEntity::Device,
            "dev_phone",
            &hlc(10),
            json!({"public_key": "YXR0YWNrZXI", "name": "Renombrado"}),
        )],
    )
    .await;

    let (name, public_key, _, _) = device_row(&test, "dev_phone").unwrap();
    assert_eq!((public_key.as_str(), name.as_str()), ("a2V5", "Renombrado"));
    assert_eq!(
        clock_of(&test, SyncEntity::Device, "dev_phone", "public_key"),
        Some(hlc(0))
    );
}

fn local_device(id: &str, name: &str, public_key: &str, current: bool) -> Device {
    Device {
        id: id.into(),
        name: name.into(),
        platform: DevicePlatform::Linux,
        public_key: public_key.into(),
        added_at: *NOW,
        telegram_auth_hash: None,
        last_seen_at: None,
        removed_at: None,
        current,
        introduced_by: None,
        first_seen_at: None,
        reviewed_at: None,
    }
}

#[tokio::test]
async fn this_device_row_only_takes_removed_at_from_peers() {
    let test = setup();
    SQLiteDeviceRepository::new(test.db.clone())
        .save(&local_device(LOCAL, "Mío", "bWlv", true))
        .await
        .unwrap();
    apply(
        &test,
        &[op(
            SyncEntity::Device,
            LOCAL,
            &hlc(10),
            device_fields("YXR0YWNrZXI", json!({"name": "Pirata", "removed_at": iso()})),
        )],
    )
    .await;

    let (name, public_key, current, removed_at) = device_row(&test, LOCAL).unwrap();
    assert_eq!((name.as_str(), public_key.as_str(), current), ("Mío", "bWlv", true));
    assert!(removed_at.is_some());
}

#[tokio::test]
async fn devices_are_never_purged_or_reactivated_by_peers() {
    let test = setup();
    apply(
        &test,
        &[op(
            SyncEntity::Device,
            "dev_phone",
            &hlc(0),
            device_fields("a2V5", json!({})),
        )],
    )
    .await;
    assert_eq!(
        apply(&test, &[purge(SyncEntity::Device, "dev_phone", &hlc(5))]).await,
        0
    );
    assert!(device_row(&test, "dev_phone").is_some());

    space_state(&test, "removed_device_ids", "[\"dev_phone\"]");
    apply(
        &test,
        &[op(
            SyncEntity::Device,
            "dev_phone",
            &hlc(6),
            json!({"removed_at": iso()}),
        )],
    )
    .await;
    apply_as(
        &test,
        &[op(
            SyncEntity::Device,
            "dev_phone",
            &hlc_at(7, 0, "dev_phone"),
            json!({"removed_at": null}),
        )],
        "dev_phone",
    )
    .await;

    let (_, _, _, removed_at) = device_row(&test, "dev_phone").unwrap();
    assert!(removed_at.is_some());
}

#[tokio::test]
async fn devices_first_seen_through_sync_need_review_unless_they_predate_this_device() {
    let test = setup();
    let devices = SQLiteDeviceRepository::new(test.db.clone());
    apply_as(
        &test,
        &[op(
            SyncEntity::Device,
            "dev_new",
            &hlc(0),
            device_fields("a2V5", json!({})),
        )],
        "dev_peer",
    )
    .await;

    let new = devices.get("dev_new").await.unwrap().unwrap();
    assert_eq!(new.introduced_by.as_deref(), Some("dev_peer"));
    assert_eq!(new.first_seen_at, Some(*NOW));
    assert!(new.reviewed_at.is_none() && new.needs_review());

    let fields = device_fields("a2V5", json!({}));
    let clocks = fields
        .as_object()
        .unwrap()
        .keys()
        .map(|name| (name.clone(), hlc(0)))
        .collect::<BTreeMap<_, _>>();
    let states = vec![EntityState {
        entity: SyncEntity::Device,
        entity_id: "dev_old".into(),
        fields: fields.as_object().cloned().unwrap(),
        clocks,
    }];
    applier(&test)
        .apply_snapshot(stream::iter(states.into_iter().map(Ok)).boxed(), &[], Some("dev_peer"))
        .await
        .unwrap();
    let old = devices.get("dev_old").await.unwrap().unwrap();
    assert_eq!(old.introduced_by.as_deref(), Some("dev_peer"));
    assert!(!old.needs_review());

    space_state(&test, "bootstrap", "{\"done\":0,\"total\":0}");
    apply(
        &test,
        &[op(
            SyncEntity::Device,
            "dev_during_bootstrap",
            &hlc(1),
            device_fields("a2V5", json!({})),
        )],
    )
    .await;
    let during = devices.get("dev_during_bootstrap").await.unwrap().unwrap();
    assert!(!during.needs_review());
}
