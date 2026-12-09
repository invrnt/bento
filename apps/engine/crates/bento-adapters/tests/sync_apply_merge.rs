//! `SQLiteSyncApplier` merge edge cases on a temporary SQLite catalog: in-batch HLC order, purges inside a batch,
//! tombstones for unknown entities, per-field snapshot merges, malformed values and keys, asset-scoped ops after a
//! purge, and the device-local `last_seen_at`.
//!

mod sync_db_support;

use std::collections::BTreeMap;

use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::sync::SQLiteSyncApplier;
use bento_adapters::sync::install_change_capture_with;
use bento_adapters::sync::mapping::format_datetime;
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::sync::{EntityState, PurgedEntry};
use chrono::{DateTime, Duration, Utc};
use futures::StreamExt;
use futures::stream;
use serde_json::{Value, json};
use sync_db_support::*;

const LOCAL: &str = "dev_local";
const PEER: &str = "dev_peer";

fn iso() -> String {
    format_datetime(&NOW)
}

fn hlc(ms: i64) -> String {
    format!("{ms:016}-{:06}-{PEER}", 0)
}

fn op(entity: SyncEntity, entity_id: &str, at: &str, fields: Value) -> SyncOperation {
    SyncOperation {
        op_id: format!("op-{}-{entity_id}-{at}", entity.as_str()),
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

fn asset_fields() -> Value {
    json!({
        "kind": "image",
        "mode": "photos",
        "folder_id": null,
        "filename": "a.jpg",
        "original_filename": "a.jpg",
        "mime_type": "image/jpeg",
        "size_bytes": 10,
        "sha256": "a".repeat(64),
        "taken_at": null,
        "exif": {"camera": "x"},
        "favorite": false,
        "created_at": iso(),
        "deleted_at": null,
    })
}

fn setup() -> TestDb {
    let test = TestDb::new();
    install_change_capture_with(&test.db, fixed_ms(1_000), fixed_now());
    set_capture(&test.db, LOCAL);
    test
}

fn applier(test: &TestDb) -> SQLiteSyncApplier {
    SQLiteSyncApplier::with_clock(
        test.db.clone(),
        PERSONAL_SPACE_ID,
        None,
        None,
        fixed_ms(1_000),
        fixed_now(),
    )
}

async fn apply(test: &TestDb, operations: &[SyncOperation]) -> i64 {
    apply_from(test, operations, None, None).await
}

async fn apply_from(
    test: &TestDb,
    operations: &[SyncOperation],
    sender: Option<&str>,
    sent_at: Option<DateTime<Utc>>,
) -> i64 {
    let batch = format!("batch-{}", operations[0].op_id);
    applier(test)
        .apply_batch_from(&batch, 1, operations, sender, sent_at)
        .await
        .unwrap()
}

async fn apply_snapshot(test: &TestDb, states: Vec<EntityState>, purged: &[PurgedEntry]) -> i64 {
    let stream = stream::iter(states.into_iter().map(Ok)).boxed();
    applier(test).apply_snapshot(stream, purged, Some(PEER)).await.unwrap()
}

fn state(entity: SyncEntity, entity_id: &str, fields: Value, clocks: &[(&str, String)]) -> EntityState {
    EntityState {
        entity,
        entity_id: entity_id.to_string(),
        fields: fields.as_object().cloned().unwrap(),
        clocks: clocks
            .iter()
            .map(|(name, at)| (name.to_string(), at.clone()))
            .collect::<BTreeMap<_, _>>(),
    }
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

/// (name, created_at, deleted_at) of a folder, datetimes as stored.
fn folder(test: &TestDb, folder_id: &str) -> Option<(String, String, Option<String>)> {
    test.conn(|conn| {
        conn.query_row(
            "SELECT name, created_at, deleted_at FROM folders WHERE id = ?",
            [folder_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok()
    })
}

#[tokio::test]
async fn ops_of_one_batch_apply_in_clock_order_whatever_order_they_arrive_in() {
    let test = setup();
    apply(
        &test,
        &[
            op(SyncEntity::Folder, "folder_1", &hlc(30), json!({"name": "C"})),
            op(SyncEntity::Folder, "folder_1", &hlc(10), folder_fields()),
            op(SyncEntity::Folder, "folder_1", &hlc(20), json!({"name": "B"})),
        ],
    )
    .await;
    assert_eq!(folder(&test, "folder_1").unwrap().0, "C");
    assert_eq!(clock_of(&test, SyncEntity::Folder, "folder_1", "name"), Some(hlc(30)));
    assert_eq!(
        clock_of(&test, SyncEntity::Folder, "folder_1", "created_at"),
        Some(hlc(10))
    );
}

#[tokio::test]
async fn a_purge_inside_a_batch_undoes_older_upserts_and_ignores_newer_ones() {
    let test = setup();
    apply(
        &test,
        &[
            op(
                SyncEntity::Asset,
                "asset_1",
                &hlc(30),
                json!({"filename": "zombie.jpg"}),
            ),
            purge(SyncEntity::Asset, "asset_1", &hlc(20)),
            op(SyncEntity::Asset, "asset_1", &hlc(10), asset_fields()),
        ],
    )
    .await;
    assert_eq!(test.count("SELECT count(*) FROM assets WHERE id = 'asset_1'"), 0);
    assert_eq!(
        test.strings(
            "SELECT hlc FROM sync_purged WHERE space_id = 'personal' AND entity = 'asset' AND entity_id = 'asset_1'"
        ),
        vec![hlc(20)]
    );
}

/// Earlier Bento versions left these clocks behind: apply sessions did not autoflush, so clocks set earlier in
/// the batch outlived the purge. The applier writes clocks immediately, so the purge removes them.
#[tokio::test]
async fn a_purge_inside_a_batch_leaves_no_field_clocks() {
    let test = setup();
    apply(
        &test,
        &[
            op(SyncEntity::Asset, "asset_1", &hlc(10), asset_fields()),
            purge(SyncEntity::Asset, "asset_1", &hlc(20)),
        ],
    )
    .await;
    assert_eq!(
        test.count("SELECT count(*) FROM sync_field_clocks WHERE entity_id = 'asset_1'"),
        0
    );
}

#[tokio::test]
async fn a_purge_of_an_entity_never_seen_here_is_a_tombstone_for_ops_and_snapshots() {
    let test = setup();
    assert_eq!(apply(&test, &[purge(SyncEntity::Folder, "folder_x", &hlc(5))]).await, 1);
    assert_eq!(
        apply(&test, &[op(SyncEntity::Folder, "folder_x", &hlc(50), folder_fields())]).await,
        0
    );
    let clocks: Vec<(&str, String)> = ["name", "parent_id", "created_at", "deleted_at"]
        .into_iter()
        .map(|name| (name, hlc(60)))
        .collect();
    assert_eq!(
        apply_snapshot(
            &test,
            vec![state(SyncEntity::Folder, "folder_x", folder_fields(), &clocks)],
            &[]
        )
        .await,
        0
    );
    assert!(folder(&test, "folder_x").is_none());
}

#[tokio::test]
async fn snapshot_tombstones_apply_before_states_and_are_terminal() {
    let test = setup();
    apply(&test, &[op(SyncEntity::Folder, "folder_1", &hlc(10), folder_fields())]).await;
    let clocks: Vec<(&str, String)> = ["name", "parent_id", "created_at", "deleted_at"]
        .into_iter()
        .map(|name| (name, hlc(40)))
        .collect();
    let mut revived = folder_fields();
    revived["name"] = json!("Revived");
    let applied = apply_snapshot(
        &test,
        vec![state(SyncEntity::Folder, "folder_1", revived, &clocks)],
        &[("folder".into(), "folder_1".into(), hlc(20))],
    )
    .await;
    assert_eq!(applied, 0);
    assert!(folder(&test, "folder_1").is_none());
}

#[tokio::test]
async fn snapshot_states_merge_field_by_field_and_unclocked_fields_only_fill_fresh_rows() {
    let test = setup();
    apply(&test, &[op(SyncEntity::Folder, "folder_1", &hlc(20), folder_fields())]).await;
    let created_before = folder(&test, "folder_1").unwrap().1;
    let later = format_datetime(&(*NOW + Duration::days(1)));
    apply_snapshot(
        &test,
        vec![
            state(
                SyncEntity::Folder,
                "folder_1",
                json!({"name": "Old", "deleted_at": iso(), "created_at": later}),
                &[("name", hlc(10)), ("deleted_at", hlc(30))],
            ),
            state(
                SyncEntity::Folder,
                "folder_2",
                json!({"name": "Fresh", "created_at": iso()}),
                &[],
            ),
        ],
        &[],
    )
    .await;

    let (name, created_at, deleted_at) = folder(&test, "folder_1").unwrap();
    assert_eq!(name, "Docs"); // the snapshot's clock is older
    assert!(deleted_at.is_some()); // newer clock wins
    assert_eq!(created_at, created_before); // no clock, existing row: kept
    assert_eq!(created_at, now_text());
    assert_eq!(
        clock_of(&test, SyncEntity::Folder, "folder_1", "deleted_at"),
        Some(hlc(30))
    );
    assert_eq!(clock_of(&test, SyncEntity::Folder, "folder_1", "name"), Some(hlc(20)));

    assert_eq!(folder(&test, "folder_2").unwrap().0, "Fresh");
    // Values without clocks carry no clock, so any genuine op overrides them.
    assert_eq!(clock_of(&test, SyncEntity::Folder, "folder_2", "name"), None);
    apply(
        &test,
        &[op(SyncEntity::Folder, "folder_2", &hlc(1), json!({"name": "Renamed"}))],
    )
    .await;
    assert_eq!(folder(&test, "folder_2").unwrap().0, "Renamed");
}

#[tokio::test]
async fn malformed_values_are_skipped_field_by_field_without_a_clock() {
    let test = setup();
    let written = apply(
        &test,
        &[op(
            SyncEntity::Folder,
            "folder_1",
            &hlc(10),
            json!({"name": "Ok", "created_at": "not a date"}),
        )],
    )
    .await;
    assert_eq!(written, 1);
    assert_eq!(folder(&test, "folder_1").unwrap().0, "Ok");
    assert_eq!(clock_of(&test, SyncEntity::Folder, "folder_1", "created_at"), None);

    apply(&test, &[op(SyncEntity::Asset, "asset_1", &hlc(10), asset_fields())]).await;
    assert_eq!(
        apply(
            &test,
            &[op(
                SyncEntity::Asset,
                "asset_1",
                &hlc(20),
                json!({"favorite": "yes", "filename": "b.jpg"}),
            )],
        )
        .await,
        1
    );
    assert_eq!(test.count("SELECT favorite FROM assets WHERE id = 'asset_1'"), 0);
    assert_eq!(
        test.strings("SELECT filename FROM assets WHERE id = 'asset_1'"),
        vec!["b.jpg"]
    );
    assert_eq!(clock_of(&test, SyncEntity::Asset, "asset_1", "favorite"), Some(hlc(10)));

    // A required field set to null is never written (the row keeps its value and its clock).
    assert_eq!(
        apply(
            &test,
            &[op(SyncEntity::Folder, "folder_1", &hlc(30), json!({"name": null}))]
        )
        .await,
        0
    );
    assert_eq!(folder(&test, "folder_1").unwrap().0, "Ok");
}

#[tokio::test]
async fn ops_with_malformed_composite_keys_write_nothing() {
    for (entity, key, fields) in [
        (
            SyncEntity::AlbumItem,
            "no-separator",
            json!({"album_id": "album_1", "asset_id": "asset_1", "removed": false}),
        ),
        (SyncEntity::AlbumItem, "album_1:", json!({"removed": false})),
        (SyncEntity::AssetSource, "asset_1", json!({"bucket_kind": "camera"})),
    ] {
        let test = setup();
        assert_eq!(apply(&test, &[op(entity, key, &hlc(10), fields)]).await, 0, "{key}");
        assert_eq!(test.count("SELECT count(*) FROM album_assets"), 0);
        assert_eq!(test.count("SELECT count(*) FROM asset_sources"), 0);
        assert_eq!(
            test.count(&format!(
                "SELECT count(*) FROM sync_field_clocks WHERE entity_id = '{key}'"
            )),
            0
        );
    }
}

#[tokio::test]
async fn asset_scoped_ops_for_a_purged_asset_create_no_rows() {
    let test = setup();
    apply(&test, &[op(SyncEntity::Asset, "asset_1", &hlc(10), asset_fields())]).await;
    apply(&test, &[purge(SyncEntity::Asset, "asset_1", &hlc(20))]).await;
    apply(
        &test,
        &[
            op(
                SyncEntity::Thumbnail,
                "thumb_1",
                &hlc(30),
                json!({"asset_id": "asset_1", "blob_id": "blob_t", "width": 1}),
            ),
            op(
                SyncEntity::AlbumItem,
                "album_1:asset_1",
                &hlc(31),
                json!({"album_id": "album_1", "asset_id": "asset_1", "created_at": iso(), "removed": false}),
            ),
        ],
    )
    .await;
    assert_eq!(test.count("SELECT count(*) FROM thumbnails WHERE id = 'thumb_1'"), 0);
    assert_eq!(test.count("SELECT count(*) FROM album_assets"), 0);
}

#[tokio::test]
async fn last_seen_at_is_local_moves_only_forward_and_ignores_unknown_senders() {
    let test = setup();
    let devices = SQLiteDeviceRepository::new(test.db.clone());
    devices
        .save(&Device {
            id: PEER.into(),
            name: "Phone".into(),
            platform: DevicePlatform::Android,
            public_key: "a2V5".into(),
            added_at: *NOW,
            telegram_auth_hash: None,
            last_seen_at: None,
            removed_at: None,
            current: false,
            introduced_by: None,
            first_seen_at: None,
            reviewed_at: None,
        })
        .await
        .unwrap();
    let later = *NOW + Duration::hours(2);
    apply_from(
        &test,
        &[op(SyncEntity::Folder, "folder_1", &hlc(10), folder_fields())],
        Some(PEER),
        Some(later),
    )
    .await;
    apply_from(
        &test,
        &[op(SyncEntity::Folder, "folder_2", &hlc(11), folder_fields())],
        Some(PEER),
        Some(*NOW),
    )
    .await;
    apply_from(
        &test,
        &[op(SyncEntity::Folder, "folder_3", &hlc(12), folder_fields())],
        Some("dev_unknown"),
        Some(later),
    )
    .await;

    let peer = devices.get(PEER).await.unwrap().unwrap();
    assert_eq!(peer.last_seen_at, Some(later));
    assert!(devices.get("dev_unknown").await.unwrap().is_none());
    assert_eq!(
        test.count("SELECT count(*) FROM sync_field_clocks WHERE entity = 'device' AND field = 'last_seen_at'"),
        0
    );
}
