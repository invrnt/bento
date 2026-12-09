//! Apply tests not covered by the inline tests of
//! `src/sync/apply.rs`: provenance of assets received from peers.

mod sync_db_support;

use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::sync::mapping::format_datetime;
use bento_adapters::sync::{SQLiteSyncApplier, install_change_capture_with};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_ports::repositories::AssetRepositoryPort;
use serde_json::{Map, Value, json};
use sync_db_support::*;

const PEER: &str = "dev_peer";

fn hlc(ms: i64) -> String {
    format!("{ms:016}-000000-{PEER}")
}

fn asset_fields() -> Map<String, Value> {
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
        "created_at": format_datetime(&NOW),
        "deleted_at": null,
    })
    .as_object()
    .cloned()
    .unwrap()
}

#[tokio::test]
async fn assets_from_peers_have_unknown_provenance_and_are_never_indexed_here() {
    let test = TestDb::new();
    install_change_capture_with(&test.db, fixed_ms(1_000), fixed_now());
    set_capture(&test.db, "dev_local");

    // `origin` is device-local: it is not a field on the wire.
    let mut with_origin = asset_fields();
    with_origin.insert("origin".into(), json!("device"));
    assert!(
        SyncOperation::new(
            "op-1",
            hlc(10),
            PEER,
            SyncEntity::Asset,
            "asset_1",
            SyncOpKind::Upsert,
            with_origin
        )
        .is_err()
    );

    let operation = SyncOperation::new(
        "op-2",
        hlc(10),
        PEER,
        SyncEntity::Asset,
        "asset_1",
        SyncOpKind::Upsert,
        asset_fields(),
    )
    .unwrap();
    SQLiteSyncApplier::with_clock(
        test.db.clone(),
        PERSONAL_SPACE_ID,
        None,
        None,
        fixed_ms(1_000),
        fixed_now(),
    )
    .apply_batch("batch-1", 1, &[operation])
    .await
    .unwrap();

    assert_eq!(
        test.count("SELECT count(*) FROM assets WHERE id = 'asset_1' AND origin IS NULL"),
        1
    );
    let remote = SQLiteAssetRepository::new(test.db.clone())
        .get("asset_1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remote.origin, None);
    assert!(!remote.ai_indexing_allowed());
}
