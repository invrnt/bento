//! Asset sources replicate like album items: held until their asset is remote, removed with the asset.
//!

mod sync_support;

use bento_adapters::db::engine::Database;
use bento_adapters::repositories::SqlAssetSourceRepository;
use bento_domain::asset_sources::{AssetSource, AssetSourceKind};
use bento_domain::media_buckets::BucketKind;
use bento_ports::repositories::{AssetSourceRepositoryPort, ClockPort};
use serde_json::Value;
use sync_support::*;

async fn pair(root: &std::path::Path) -> (SyncDevice, SyncDevice) {
    let clock = SyncClock::new();
    let cloud = root.join("cloud");
    let first = make_cloud_device(root, &cloud, "phone", &clock);
    let second = make_cloud_device(root, &cloud, "laptop", &clock);
    create_vault(&first).await;
    join_vault(&second, &first).await;
    first.sync().await;
    second.sync().await;
    (first, second)
}

/// (asset_id, device_id, kind, label, bucket_kind, added_at to the second), sorted.
fn sources(db: &Database) -> Vec<Vec<Value>> {
    let mut rows: Vec<Vec<Value>> = query_rows(
        db,
        "SELECT asset_id, device_id, kind, label, bucket_kind, added_at FROM asset_sources",
    )
    .into_iter()
    .map(|mut row| {
        let added = iso(row[5].as_str().unwrap());
        row[5] = Value::String(added[..19].to_string());
        row
    })
    .collect();
    rows.sort_by_key(|row| serde_json::to_string(row).unwrap());
    rows
}

fn source(
    asset_id: &str,
    device_id: &str,
    kind: AssetSourceKind,
    label: Option<&str>,
    bucket: Option<BucketKind>,
    clock: &SyncClock,
) -> AssetSource {
    AssetSource {
        asset_id: asset_id.into(),
        device_id: device_id.into(),
        kind,
        label: label.map(str::to_string),
        bucket_kind: bucket,
        added_at: clock.now(),
    }
}

fn purged(device: &SyncDevice, entity_id: &str) -> bool {
    device.count(&format!(
        "SELECT COUNT(*) FROM sync_purged WHERE space_id = 'personal' AND entity = 'asset' AND entity_id = '{entity_id}'"
    )) == 1
}

#[tokio::test]
async fn asset_sources_follow_their_asset_and_disappear_with_its_purge() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = pair(tmp.path()).await;
    let repository = SqlAssetSourceRepository::new(first.db.clone());
    let me = first.device_id();

    first.add_asset_with("asset_photo", "foto.jpg", None, false).await;
    first.store_local_original("asset_photo").await;
    for item in [
        source(
            "asset_photo",
            &me,
            AssetSourceKind::PhoneFolder,
            Some("Cámara"),
            Some(BucketKind::Camera),
            &first.clock,
        ),
        source("asset_photo", &me, AssetSourceKind::Upload, None, None, &first.clock),
        source(
            "asset_photo",
            &me,
            AssetSourceKind::FolderBackup,
            Some("C:/Fotos"),
            None,
            &first.clock,
        ),
    ] {
        repository.add(&item).await.unwrap();
    }
    exchange(&[&first, &second]).await;
    // Held with their asset until the original is remote.
    assert!(sources(&second.db).is_empty());

    first.clock.tick();
    first.store_remote_original("asset_photo", None).await;
    exchange(&[&first, &second]).await;
    assert_eq!(sources(&second.db), sources(&first.db));
    let kinds: Vec<(Value, Value)> = sources(&second.db)
        .into_iter()
        .map(|row| (row[2].clone(), row[3].clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (Value::from("folder_backup"), Value::from("C:/Fotos")),
            (Value::from("phone_folder"), Value::from("Cámara")),
            (Value::from("upload"), Value::from("")),
        ]
    );
    assert_eq!(first.adapters.outbox.backlog(0).await.unwrap().count, 0);

    // A late source from the other device converges back.
    first.clock.tick();
    SqlAssetSourceRepository::new(second.db.clone())
        .add(&source(
            "asset_photo",
            &second.device_id(),
            AssetSourceKind::Share,
            None,
            None,
            &first.clock,
        ))
        .await
        .unwrap();
    exchange(&[&second, &first]).await;
    assert_eq!(sources(&first.db).len(), 4);
    assert_eq!(sources(&first.db), sources(&second.db));

    first.clock.tick();
    first.purge("assets", "id = 'asset_photo'");
    exchange(&[&first, &second]).await;
    for device in [&first, &second] {
        assert!(sources(&device.db).is_empty());
        assert!(purged(device, "asset_photo"));
    }
}

#[tokio::test]
async fn snapshot_bootstrap_carries_asset_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let cloud = tmp.path().join("cloud");
    let first = make_cloud_device(tmp.path(), &cloud, "phone", &clock);
    let second = make_cloud_device(tmp.path(), &cloud, "laptop", &clock);

    create_vault(&first).await;
    first.sync().await;
    first.add_asset("asset_a", "foto.jpg").await;
    first.add_asset("asset_b", "foto.jpg").await;
    let repository = SqlAssetSourceRepository::new(first.db.clone());
    for asset_id in ["asset_a", "asset_b"] {
        repository
            .add(&source(
                asset_id,
                &first.device_id(),
                AssetSourceKind::PhoneFolder,
                Some("WhatsApp Images"),
                None,
                &clock,
            ))
            .await
            .unwrap();
    }
    first.sync().await;
    let context = first.context().await;
    assert!(first.engine.maybe_snapshot(&context, true).await.unwrap());

    join_vault(&second, &first).await;
    second.sync().await;
    assert_eq!(sources(&second.db).len(), 2);
    assert_eq!(sources(&second.db), sources(&first.db));
}
