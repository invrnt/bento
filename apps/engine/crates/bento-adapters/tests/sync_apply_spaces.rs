//! The applier, snapshot source and full-state publisher work per space: batches, clocks, tombstones and rows.
//!
//! `test_adapter_bundle_is_built_for_one_space` is
//! covered by `adapter_bundle_is_built_for_one_space` in `src/sync/mod.rs`.

mod sync_db_support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bento_adapters::sync::mapping::format_datetime;
use bento_adapters::sync::{AssetIndexData, SQLiteFullStatePublisher, SQLiteSnapshotSource, SQLiteSyncApplier};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_ports::repositories::ClockPort;
use bento_ports::sync::{EntityState, PurgedEntry, SyncApplyPort};
use chrono::{DateTime, Utc};
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use sync_db_support::*;

const SPACE: &str = "spc_x";
const LOCAL: &str = "dev_local";
const PEER: &str = "dev_peer";

struct FixedClock;

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *NOW
    }
}

fn iso() -> String {
    format_datetime(&NOW)
}

fn folder_fields() -> Value {
    json!({"name": "Docs", "parent_id": null, "created_at": iso(), "deleted_at": null})
}

fn album_fields() -> Value {
    json!({"title": "Viaje", "created_at": iso(), "deleted_at": null})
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
        "favorite": false,
        "created_at": iso(),
        "deleted_at": null,
    })
}

fn blob_fields(asset_id: &str) -> Value {
    json!({"kind": "original", "size_bytes": 10, "encryption_mode": "none", "format_version": 1, "asset_id": asset_id})
}

fn pack_fields() -> Value {
    json!({"entry_count": 0, "created_at": iso()})
}

fn device_fields() -> Value {
    json!({"name": "Teléfono", "platform": "android", "public_key": "cHVibGljLWtleQ", "added_at": iso()})
}

fn hlc(ms: i64) -> String {
    format!("{ms:016}-000000-{PEER}")
}

fn op(entity: SyncEntity, entity_id: &str, at: &str, fields: Value) -> SyncOperation {
    SyncOperation {
        op_id: format!("op-{}-{entity_id}-{at}", entity.as_str()),
        hlc: at.to_string(),
        device_id: PEER.to_string(),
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

fn setup() -> TestDb {
    let test = TestDb::new();
    set_capture(&test.db, LOCAL);
    test
}

fn applier(test: &TestDb, space_id: &str) -> SQLiteSyncApplier {
    SQLiteSyncApplier::with_clock(test.db.clone(), space_id, None, None, fixed_ms(1_000), fixed_now())
}

async fn apply_in(test: &TestDb, space_id: &str, batch: &str, operations: &[SyncOperation]) -> i64 {
    SyncApplyPort::apply_batch(&applier(test, space_id), batch, 1, operations)
        .await
        .unwrap()
}

async fn apply(test: &TestDb, operations: &[SyncOperation]) -> i64 {
    apply_in(test, PERSONAL_SPACE_ID, "b1", operations).await
}

fn clocks_of(test: &TestDb, entity: SyncEntity, entity_id: &str) -> BTreeSet<(String, String)> {
    pairs(
        test,
        &format!(
            "SELECT space_id, field FROM sync_field_clocks WHERE entity = '{}' AND entity_id = '{entity_id}'",
            entity.as_str()
        ),
    )
}

/// Two text columns of every row.
fn pairs(test: &TestDb, sql: &str) -> BTreeSet<(String, String)> {
    test.conn(|conn| {
        let mut statement = conn.prepare(sql).unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<BTreeSet<_>, _>>()
            .unwrap()
    })
}

fn triples(test: &TestDb, sql: &str) -> BTreeSet<(String, String, String)> {
    test.conn(|conn| {
        let mut statement = conn.prepare(sql).unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<BTreeSet<_>, _>>()
            .unwrap()
    })
}

fn one(test: &TestDb, sql: &str) -> Option<String> {
    test.strings(sql).into_iter().next()
}

#[tokio::test]
async fn batches_are_idempotent_per_space() {
    let test = setup();
    assert!(apply(&test, &[op(SyncEntity::Asset, "asset_p", &hlc(10), asset_fields())]).await > 0);
    assert_eq!(
        apply(
            &test,
            &[op(SyncEntity::Asset, "asset_p", &hlc(11), json!({"filename": "b.jpg"}))]
        )
        .await,
        0
    );

    assert!(
        apply_in(
            &test,
            SPACE,
            "b1",
            &[op(SyncEntity::Asset, "asset_x", &hlc(12), asset_fields())]
        )
        .await
            > 0
    );
    assert_eq!(
        apply_in(
            &test,
            SPACE,
            "b1",
            &[op(SyncEntity::Asset, "asset_x", &hlc(13), json!({"filename": "c.jpg"}))]
        )
        .await,
        0
    );

    assert_eq!(
        pairs(&test, "SELECT space_id, batch_id FROM sync_applied_batches"),
        BTreeSet::from([
            (PERSONAL_SPACE_ID.to_string(), "b1".to_string()),
            (SPACE.to_string(), "b1".to_string())
        ])
    );
    assert_eq!(
        pairs(&test, "SELECT filename, space_id FROM assets WHERE id = 'asset_p'"),
        BTreeSet::from([("a.jpg".to_string(), PERSONAL_SPACE_ID.to_string())])
    );
    assert_eq!(
        pairs(&test, "SELECT filename, space_id FROM assets WHERE id = 'asset_x'"),
        BTreeSet::from([("a.jpg".to_string(), SPACE.to_string())])
    );
}

#[tokio::test]
async fn rows_created_by_a_space_applier_belong_to_it_with_its_clocks() {
    let test = setup();
    let applied = apply_in(
        &test,
        SPACE,
        "b1",
        &[
            op(SyncEntity::Folder, "folder_x", &hlc(10), folder_fields()),
            op(SyncEntity::Asset, "asset_x", &hlc(11), asset_fields()),
            op(SyncEntity::Album, "album_x", &hlc(12), album_fields()),
            op(SyncEntity::Blob, "blob_x", &hlc(13), blob_fields("asset_x")),
            op(SyncEntity::ThumbnailPack, "pack_x", &hlc(14), pack_fields()),
            op(
                SyncEntity::AlbumItem,
                "album_x:asset_x",
                &hlc(15),
                json!({"album_id": "album_x", "asset_id": "asset_x"}),
            ),
        ],
    )
    .await;

    assert!(applied > 0);
    for (table, row_id) in [
        ("folders", "folder_x"),
        ("assets", "asset_x"),
        ("albums", "album_x"),
        ("blob_refs", "blob_x"),
        ("thumbnail_packs", "pack_x"),
    ] {
        assert_eq!(
            one(&test, &format!("SELECT space_id FROM {table} WHERE id = '{row_id}'")).as_deref(),
            Some(SPACE),
            "{table}"
        );
    }
    assert_eq!(
        test.count("SELECT count(*) FROM album_assets WHERE album_id = 'album_x' AND asset_id = 'asset_x'"),
        1
    );
    let spaces: BTreeSet<String> = test
        .strings("SELECT DISTINCT space_id FROM sync_field_clocks")
        .into_iter()
        .collect();
    assert_eq!(spaces, BTreeSet::from([SPACE.to_string()]));
    assert!(clocks_of(&test, SyncEntity::Asset, "asset_x").contains(&(SPACE.to_string(), "filename".to_string())));
}

#[tokio::test]
async fn a_space_op_never_changes_a_row_of_another_space() {
    let test = setup();
    apply(
        &test,
        &[
            op(SyncEntity::Asset, "asset_p", &hlc(10), asset_fields()),
            op(SyncEntity::Folder, "folder_p", &hlc(10), folder_fields()),
            op(SyncEntity::Album, "album_p", &hlc(10), album_fields()),
        ],
    )
    .await;

    let applied = apply_in(
        &test,
        SPACE,
        "b1",
        &[
            op(
                SyncEntity::Asset,
                "asset_p",
                &hlc(20),
                json!({"filename": "pirata.jpg", "favorite": true}),
            ),
            op(SyncEntity::Folder, "folder_p", &hlc(20), json!({"name": "Pirata"})),
            op(
                SyncEntity::Thumbnail,
                "thumb_x",
                &hlc(20),
                json!({"asset_id": "asset_p", "blob_id": null}),
            ),
            op(
                SyncEntity::AlbumItem,
                "album_p:asset_p",
                &hlc(20),
                json!({"album_id": "album_p", "asset_id": "asset_p"}),
            ),
            op(
                SyncEntity::AssetSource,
                &format!("asset_p:{PEER}:camera:"),
                &hlc(20),
                json!({"added_at": iso()}),
            ),
            purge(SyncEntity::Album, "album_p", &hlc(21)),
        ],
    )
    .await;

    assert_eq!(applied, 0);
    let asset = test.conn(|conn| {
        conn.query_row(
            "SELECT filename, favorite, space_id FROM assets WHERE id = 'asset_p'",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .unwrap()
    });
    assert_eq!(asset, ("a.jpg".to_string(), false, PERSONAL_SPACE_ID.to_string()));
    assert_eq!(
        one(&test, "SELECT name FROM folders WHERE id = 'folder_p'").as_deref(),
        Some("Docs")
    );
    assert_eq!(test.count("SELECT count(*) FROM albums WHERE id = 'album_p'"), 1);
    assert_eq!(test.count("SELECT count(*) FROM thumbnails WHERE id = 'thumb_x'"), 0);
    assert_eq!(test.count("SELECT count(*) FROM album_assets"), 0);
    assert_eq!(test.count("SELECT count(*) FROM asset_sources"), 0);
    assert_eq!(test.count("SELECT count(*) FROM sync_purged"), 0);
    assert!(
        clocks_of(&test, SyncEntity::Asset, "asset_p")
            .iter()
            .all(|(space, _)| space == PERSONAL_SPACE_ID)
    );
}

#[tokio::test]
async fn a_space_purge_leaves_the_personal_row() {
    let test = setup();
    apply(&test, &[op(SyncEntity::Asset, "asset_p", &hlc(10), asset_fields())]).await;

    assert_eq!(
        apply_in(&test, SPACE, "b1", &[purge(SyncEntity::Asset, "asset_p", &hlc(20))]).await,
        0
    );
    assert_eq!(test.count("SELECT count(*) FROM assets WHERE id = 'asset_p'"), 1);
}

#[tokio::test]
async fn tombstones_are_per_space() {
    let test = setup();
    apply_in(
        &test,
        SPACE,
        "b1",
        &[op(SyncEntity::Asset, "asset_x", &hlc(10), asset_fields())],
    )
    .await;
    apply_in(&test, SPACE, "b2", &[purge(SyncEntity::Asset, "asset_x", &hlc(11))]).await;
    apply_in(
        &test,
        PERSONAL_SPACE_ID,
        "b3",
        &[purge(SyncEntity::Album, "album_p", &hlc(12))],
    )
    .await;

    assert_eq!(test.count("SELECT count(*) FROM assets WHERE id = 'asset_x'"), 0);
    assert_eq!(
        triples(&test, "SELECT space_id, entity, entity_id FROM sync_purged"),
        BTreeSet::from([
            (SPACE.to_string(), "asset".to_string(), "asset_x".to_string()),
            (
                PERSONAL_SPACE_ID.to_string(),
                "album".to_string(),
                "album_p".to_string()
            ),
        ])
    );
    // The personal space has no tombstone for asset_x: the same id is a new asset there.
    assert!(
        apply_in(
            &test,
            PERSONAL_SPACE_ID,
            "b4",
            &[op(SyncEntity::Asset, "asset_x", &hlc(13), asset_fields())]
        )
        .await
            > 0
    );
}

#[tokio::test]
async fn device_ops_apply_only_in_the_personal_space() {
    let test = setup();
    assert_eq!(
        apply_in(
            &test,
            SPACE,
            "b1",
            &[op(SyncEntity::Device, "dev_phone", &hlc(10), device_fields())]
        )
        .await,
        0
    );
    assert_eq!(test.count("SELECT count(*) FROM devices WHERE id = 'dev_phone'"), 0);

    assert!(apply(&test, &[op(SyncEntity::Device, "dev_phone", &hlc(11), device_fields())]).await > 0);
    assert_eq!(test.count("SELECT count(*) FROM devices WHERE id = 'dev_phone'"), 1);
}

fn all_clocks(fields: &Value, at: &str) -> BTreeMap<String, String> {
    fields
        .as_object()
        .unwrap()
        .keys()
        .map(|name| (name.clone(), at.to_string()))
        .collect()
}

#[tokio::test]
async fn snapshot_states_are_ignored_for_devices_outside_personal() {
    let test = setup();
    let states = vec![
        EntityState {
            entity: SyncEntity::Device,
            entity_id: "dev_phone".into(),
            fields: device_fields().as_object().cloned().unwrap(),
            clocks: all_clocks(&device_fields(), &hlc(10)),
        },
        EntityState {
            entity: SyncEntity::Album,
            entity_id: "album_x".into(),
            fields: album_fields().as_object().cloned().unwrap(),
            clocks: all_clocks(&album_fields(), &hlc(10)),
        },
    ];
    let purged: Vec<PurgedEntry> = vec![("device".into(), "dev_old".into(), hlc(5))];
    let applied = applier(&test, SPACE)
        .apply_snapshot(stream::iter(states.into_iter().map(Ok)).boxed(), &purged, None)
        .await
        .unwrap();

    assert!(applied > 0);
    assert_eq!(test.count("SELECT count(*) FROM devices WHERE id = 'dev_phone'"), 0);
    assert_eq!(
        one(&test, "SELECT space_id FROM albums WHERE id = 'album_x'").as_deref(),
        Some(SPACE)
    );
    assert_eq!(test.count("SELECT count(*) FROM sync_purged"), 0);
}

/// Rows of one space as a device holds them after sync: a remote original makes the asset publishable.
fn seed_space(test: &TestDb, space_id: &str, suffix: &str) {
    let now = now_text();
    let sha = "a".repeat(64);
    let filename_clock = hlc(10);
    let gone_clock = hlc(9);
    test.exec(&format!(
        "INSERT INTO folders (id, name, created_at, updated_at, space_id) \
         VALUES ('folder_{suffix}', 'Docs', '{now}', '{now}', '{space_id}');
         INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
         processing_state, favorite, created_at, updated_at, space_id) VALUES ('asset_{suffix}', 'image', 'photos', \
         'a.jpg', 'a.jpg', 'image/jpeg', 10, '{sha}', 'indexed', 0, '{now}', '{now}', '{space_id}');
         INSERT INTO albums (id, title, created_at, updated_at, space_id) \
         VALUES ('album_{suffix}', 'Viaje', '{now}', '{now}', '{space_id}');
         INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, encryption_mode, format_version, \
         created_at, space_id) VALUES ('blob_{suffix}', 'asset_{suffix}', 'telegram', 'original', \
         'vault/blob_{suffix}', 10, 'none', 1, '{now}', '{space_id}');
         INSERT INTO thumbnails (id, asset_id, blob_ref_id, created_at) \
         VALUES ('thumb_{suffix}', 'asset_{suffix}', 'blob_{suffix}', '{now}');
         INSERT INTO thumbnail_packs (id, blob_ref_id, created_at, space_id) \
         VALUES ('pack_{suffix}', 'blob_{suffix}', '{now}', '{space_id}');
         INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('album_{suffix}', 'asset_{suffix}', '{now}');
         INSERT INTO asset_sources (asset_id, device_id, kind, label, added_at) \
         VALUES ('asset_{suffix}', '{PEER}', 'camera', '', '{now}');
         INSERT INTO sync_field_clocks (space_id, entity, entity_id, field, hlc) \
         VALUES ('{space_id}', 'asset', 'asset_{suffix}', 'filename', '{filename_clock}');
         INSERT INTO sync_purged (space_id, entity, entity_id, hlc, purged_at) \
         VALUES ('{space_id}', 'asset', 'gone_{suffix}', '{gone_clock}', '{now}');"
    ));
}

fn seeded() -> TestDb {
    let test = setup();
    seed_space(&test, PERSONAL_SPACE_ID, "p");
    seed_space(&test, SPACE, "x");
    test.exec(&format!(
        "INSERT INTO devices (id, name, platform, public_key, added_at) \
         VALUES ('dev_phone', 'Teléfono', 'android', 'cHVibGljLWtleQ', '{}')",
        now_text()
    ));
    test
}

fn index(test: &TestDb) -> Arc<AssetIndexData> {
    Arc::new(AssetIndexData::new(
        test.db.clone(),
        Arc::new(FixedClock),
        None,
        None,
        None,
    ))
}

async fn snapshot(test: &TestDb, space_id: &str) -> (Vec<EntityState>, Vec<PurgedEntry>) {
    let source = SQLiteSnapshotSource::new(test.db.clone(), index(test), space_id);
    let states: Vec<EntityState> = source.iter_states().map(|state| state.unwrap()).collect().await;
    (states, source.purged().await.unwrap())
}

fn expected(suffix: &str) -> BTreeSet<(String, String)> {
    [
        ("folder", format!("folder_{suffix}")),
        ("album", format!("album_{suffix}")),
        ("asset", format!("asset_{suffix}")),
        ("blob", format!("blob_{suffix}")),
        ("thumbnail", format!("thumb_{suffix}")),
        ("thumbnail_pack", format!("pack_{suffix}")),
        ("album_item", format!("album_{suffix}:asset_{suffix}")),
        ("asset_source", format!("asset_{suffix}:{PEER}:camera:")),
    ]
    .into_iter()
    .map(|(entity, id)| (entity.to_string(), id))
    .collect()
}

fn keys(states: &[EntityState]) -> BTreeSet<(String, String)> {
    states
        .iter()
        .map(|state| (state.entity.as_str().to_string(), state.entity_id.clone()))
        .collect()
}

#[tokio::test]
async fn snapshot_source_reads_only_its_space() {
    let test = seeded();
    let (personal_states, personal_purged) = snapshot(&test, PERSONAL_SPACE_ID).await;
    let (shared_states, shared_purged) = snapshot(&test, SPACE).await;

    let mut personal_expected = expected("p");
    personal_expected.insert(("device".to_string(), "dev_phone".to_string()));
    assert_eq!(keys(&personal_states), personal_expected);
    assert_eq!(keys(&shared_states), expected("x"));
    assert_eq!(
        personal_purged,
        vec![("asset".to_string(), "gone_p".to_string(), hlc(9))]
    );
    assert_eq!(shared_purged, vec![("asset".to_string(), "gone_x".to_string(), hlc(9))]);
    let shared_asset = shared_states
        .iter()
        .find(|state| state.entity == SyncEntity::Asset)
        .unwrap();
    assert_eq!(shared_asset.clocks, BTreeMap::from([("filename".to_string(), hlc(10))]));
}

#[tokio::test]
async fn full_state_publisher_writes_only_its_space_to_its_outbox() {
    let test = seeded();
    let publisher =
        SQLiteFullStatePublisher::with_clock(test.db.clone(), index(&test), SPACE, fixed_ms(1_000), fixed_now());

    let count = publisher.publish_full_state().await.unwrap();

    let rows = triples(&test, "SELECT space_id, entity, entity_id FROM sync_outbox");
    assert_eq!(count, test.count("SELECT count(*) FROM sync_outbox"));
    assert_eq!(
        rows.iter().map(|row| row.0.clone()).collect::<BTreeSet<_>>(),
        BTreeSet::from([SPACE.to_string()])
    );
    assert_eq!(
        rows.iter()
            .map(|row| (row.1.clone(), row.2.clone()))
            .collect::<BTreeSet<_>>(),
        expected("x")
    );
    let clock_spaces: BTreeSet<String> = test
        .strings("SELECT DISTINCT space_id FROM sync_field_clocks WHERE entity_id = 'blob_x'")
        .into_iter()
        .collect();
    assert_eq!(clock_spaces, BTreeSet::from([SPACE.to_string()]));
}
