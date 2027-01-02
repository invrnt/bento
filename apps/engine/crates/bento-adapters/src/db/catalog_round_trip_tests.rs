//! Repository round trips after migration 0004 (blob parts, devices).

use std::sync::Arc;

use chrono::TimeDelta;

use bento_domain::assets::{AssetKind, AssetMode};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

use super::test_support::{FixedClock, SHA, make_asset, migrated_database, now};
use crate::media::catalog::{SQLiteBlobRefCatalog, SQLiteThumbnailCatalog};
use crate::repositories::assets::SQLiteAssetRepository;
use crate::repositories::devices::SQLiteDeviceRepository;

#[tokio::test]
async fn blob_parts_epoch_and_format_round_trip_through_the_catalog() {
    let (dir, db) = migrated_database();
    SQLiteAssetRepository::new(db.clone())
        .add(&make_asset("asset_1", SHA, None, AssetKind::Image, AssetMode::Photos))
        .await
        .unwrap();
    let clock: Arc<dyn ClockPort> = FixedClock::new(now());
    let catalog = SQLiteBlobRefCatalog::new(db.clone(), clock.clone());
    let thumbnails =
        SQLiteThumbnailCatalog::new(db.clone(), clock.clone(), SQLiteBlobRefCatalog::new(db.clone(), clock));
    let parts = vec![
        BlobPart::new(0, "-1001000000001", "10", 512).unwrap(),
        BlobPart::new(1, "-1001000000001", "11", 100).unwrap(),
    ];
    let mut encryption = EncryptionMetadata::new(EncryptionMode::AesGcmStream);
    encryption.key_epoch = Some(3);
    encryption.format_version = 2;
    let blob_ref = BlobRef {
        sha256: Some("b".repeat(64)),
        encryption,
        parts: parts.clone(),
        ..BlobRef::new(
            "blob_v2",
            Some("asset_1".into()),
            StorageBackend::Telegram,
            BlobKind::Original,
            "vault/blob_v2",
            580,
        )
        .unwrap()
    }
    .checked()
    .unwrap();

    catalog.add(&blob_ref).await.unwrap();
    assert_eq!(catalog.get("blob_v2").await.unwrap().as_ref(), Some(&blob_ref));
    assert_eq!(
        catalog
            .latest_for_asset("asset_1", BlobKind::Original)
            .await
            .unwrap()
            .as_ref(),
        Some(&blob_ref)
    );

    let mut first = parts[0].clone();
    first.message_id = "20".into();
    let reuploaded = BlobRef {
        parts: vec![first.clone()],
        ..blob_ref.clone()
    };
    catalog.add(&reuploaded).await.unwrap();
    assert_eq!(catalog.get("blob_v2").await.unwrap().as_ref(), Some(&reuploaded));
    let count = |id: &str| -> i64 {
        rusqlite::Connection::open(dir.path().join("bento.sqlite3"))
            .unwrap()
            .query_row("SELECT COUNT(*) FROM blob_parts WHERE blob_ref_id = ?1", [id], |row| {
                row.get(0)
            })
            .unwrap()
    };
    assert_eq!(count("blob_v2"), 1);

    let thumbnail = BlobRef {
        id: "blob_thumb".into(),
        kind: BlobKind::Thumbnail,
        object_key: "vault/thumb".into(),
        parts: vec![parts[0].clone()],
        ..blob_ref.clone()
    };
    thumbnails.add("asset_1", &thumbnail, Some(64), Some(64)).await.unwrap();
    assert_eq!(
        thumbnails.latest_thumbnail_blob("asset_1").await.unwrap().as_ref(),
        Some(&thumbnail)
    );

    let local = BlobRef::new(
        "blob_local",
        Some("asset_1".into()),
        StorageBackend::Local,
        BlobKind::Preview,
        "previews/a.jpg",
        5,
    )
    .unwrap();
    catalog.add(&local).await.unwrap();
    assert_eq!(catalog.get("blob_local").await.unwrap().as_ref(), Some(&local));

    let connection = rusqlite::Connection::open(dir.path().join("bento.sqlite3")).unwrap();
    connection.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    connection
        .execute("DELETE FROM blob_refs WHERE id = 'blob_thumb'", [])
        .unwrap();
    assert_eq!(count("blob_thumb"), 0);
}

#[tokio::test]
async fn device_repository_round_trip_and_single_current_device() {
    let (_dir, db) = migrated_database();
    let repository = SQLiteDeviceRepository::new(db);
    let mut laptop = Device::new(
        "dev_laptop",
        "Portátil de Ana",
        DevicePlatform::Linux,
        "cHVibGljLWtleQ",
        now(),
    );
    laptop.telegram_auth_hash = Some(-(1i64 << 62) + 7);
    laptop.current = true;
    let mut desktop = Device::new(
        "dev_desktop",
        "Escritorio",
        DevicePlatform::Windows,
        "b3RoZXI",
        now() + TimeDelta::minutes(5),
    );
    desktop.last_seen_at = Some(now() + TimeDelta::hours(1));

    repository.save(&laptop).await.unwrap();
    repository.save(&desktop).await.unwrap();

    assert_eq!(repository.get("dev_laptop").await.unwrap(), Some(laptop.clone()));
    assert_eq!(repository.get("dev_missing").await.unwrap(), None);
    assert_eq!(
        repository.list(false).await.unwrap(),
        vec![laptop.clone(), desktop.clone()]
    );

    let mut removed = desktop.clone();
    removed.removed_at = Some(now() + TimeDelta::days(1));
    repository.save(&removed).await.unwrap();
    assert_eq!(repository.list(false).await.unwrap(), vec![laptop.clone()]);
    assert_eq!(repository.list(true).await.unwrap(), vec![laptop, removed.clone()]);

    removed.current = true;
    repository.save(&removed).await.unwrap();
    let current: Vec<String> = repository
        .list(true)
        .await
        .unwrap()
        .into_iter()
        .filter(|device| device.current)
        .map(|device| device.id)
        .collect();
    assert_eq!(current, ["dev_desktop"]);
}

#[tokio::test]
async fn device_repository_maps_unknown_platforms_to_other() {
    let (dir, db) = migrated_database();
    let connection = rusqlite::Connection::open(dir.path().join("bento.sqlite3")).unwrap();
    connection
        .execute_batch(
            "INSERT INTO devices (id, name, platform, public_key, added_at, is_current)
             VALUES ('dev_phone', 'Teléfono', 'plan9', 'a2V5', '2026-01-01 12:00:00', 0);
             INSERT INTO devices (id, name, platform, public_key, added_at, is_current)
             VALUES ('dev_android', 'Pixel', 'android', 'a2V6', '2026-01-01 12:00:00', 0);",
        )
        .unwrap();
    let repository = SQLiteDeviceRepository::new(db);

    let phone = repository.get("dev_phone").await.unwrap().unwrap();
    let android = repository.get("dev_android").await.unwrap().unwrap();

    assert_eq!(phone.platform, DevicePlatform::Other);
    assert_eq!(android.platform, DevicePlatform::Android);
    assert_eq!(phone.added_at, now());
}
