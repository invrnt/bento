//! Two devices of one account converge through the encrypted Sync channel of the fake cloud.
//!

mod sync_support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use bento_adapters::db::engine::DbError;
use bento_application::drive::{
    CreateFolderCommand, MoveAssetCommand, MoveFolderCommand, RenameFolderCommand, UpdateAssetCommand,
};
use bento_application::photos::{AddAlbumAssetCommand, CreateAlbumCommand, UpdateAlbumCommand};
use bento_application::sync::keys::build_keys_message;
use bento_domain::errors::DomainError;
use bento_domain::security::SealPurpose;
use bento_domain::sync::{SyncBatch, SyncMessageKind, SyncOperation};
use bento_ports::repositories::ClockPort;
use bento_ports::sync::{OutboxBacklog, OutboxEntry, SyncOutboxPort, SyncOutboxStorePort};
use serde_json::{Value, json};
use sync_support::*;

fn folder(name: &str) -> CreateFolderCommand {
    CreateFolderCommand {
        name: name.into(),
        parent_id: None,
        space_id: None,
    }
}

fn item(album_id: &str, asset_id: &str) -> AddAlbumAssetCommand {
    AddAlbumAssetCommand {
        album_id: album_id.into(),
        asset_id: asset_id.into(),
    }
}

fn album(title: &str) -> CreateAlbumCommand {
    CreateAlbumCommand {
        title: title.into(),
        space_id: None,
    }
}

fn purged(device: &SyncDevice, entity: &str, entity_id: &str) -> bool {
    device.count(&format!(
        "SELECT COUNT(*) FROM sync_purged WHERE space_id = 'personal' AND entity = '{entity}' AND entity_id = '{entity_id}'"
    )) == 1
}

#[tokio::test]
async fn create_rename_move_favorite_album_converge_both_directions() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    let docs = first.drive().create_folder(folder("Documentos")).await.unwrap();
    let trips = first.drive().create_folder(folder("Viajes")).await.unwrap();
    first
        .add_asset_with("asset_beach", "playa.jpg", Some(&trips.id), true)
        .await;
    let summer = first.photos().create_album(&album("Verano")).await.unwrap();
    first
        .photos()
        .add_asset_to_album(&item(&summer.id, "asset_beach"))
        .await
        .unwrap();
    exchange(&[&first, &second]).await;
    assert_eq!(synced_state(&first.db), synced_state(&second.db));
    assert_eq!(
        synced_state(&second.db).album_items,
        vec![(summer.id.clone(), "asset_beach".to_string())]
    );

    first.clock.tick();
    let drive = second.drive();
    drive
        .rename_folder(RenameFolderCommand {
            folder_id: docs.id.clone(),
            name: "Papeles".into(),
        })
        .await
        .unwrap();
    drive
        .move_folder(MoveFolderCommand {
            folder_id: docs.id.clone(),
            parent_id: Some(trips.id.clone()),
        })
        .await
        .unwrap();
    second.photos().toggle_favorite("asset_beach").await.unwrap();
    drive
        .rename_asset(UpdateAssetCommand {
            asset_id: "asset_beach".into(),
            filename: "playa-2026.jpg".into(),
        })
        .await
        .unwrap();
    drive
        .move_asset(MoveAssetCommand {
            asset_id: "asset_beach".into(),
            folder_id: None,
        })
        .await
        .unwrap();
    second.add_asset("asset_cat", "gato.jpg").await;
    second
        .photos()
        .add_asset_to_album(&item(&summer.id, "asset_cat"))
        .await
        .unwrap();
    second
        .photos()
        .remove_asset_from_album(&item(&summer.id, "asset_beach"))
        .await
        .unwrap();
    exchange(&[&second, &first]).await;

    let state = synced_state(&first.db);
    assert_eq!(state, synced_state(&second.db));
    assert_eq!(state.folders[&docs.id][..2], [json!("Papeles"), json!(trips.id)]);
    let beach = &state.assets["asset_beach"];
    assert_eq!(
        (
            &beach[asset_col::FOLDER_ID],
            &beach[asset_col::FILENAME],
            &beach[asset_col::FAVORITE]
        ),
        (&Value::Null, &json!("playa-2026.jpg"), &json!(true))
    );
    assert_eq!(state.album_items, vec![(summer.id.clone(), "asset_cat".to_string())]);
}

#[tokio::test]
async fn album_rename_and_delete_converge_while_the_cover_stays_local() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first.add_asset("asset_sun", "sol.jpg").await;
    let summer = first.photos().create_album(&album("Verano")).await.unwrap();
    first
        .photos()
        .add_asset_to_album(&item(&summer.id, "asset_sun"))
        .await
        .unwrap();
    exchange(&[&first, &second]).await;

    first.clock.tick();
    first
        .photos()
        .update_album(&UpdateAlbumCommand {
            album_id: summer.id.clone(),
            title: Some("Verano 2026".into()),
            cover_asset_id: Some("asset_sun".into()),
            set_cover: true,
        })
        .await
        .unwrap();
    exchange(&[&first, &second]).await;
    let state = synced_state(&second.db);
    assert_eq!(state, synced_state(&first.db));
    assert_eq!(state.albums[&summer.id][0], json!("Verano 2026"));
    // The cover is device-local.
    assert_eq!(
        second.photos().get_album(&summer.id).await.unwrap().cover_asset_id,
        None
    );
    assert_eq!(
        first
            .photos()
            .get_album(&summer.id)
            .await
            .unwrap()
            .cover_asset_id
            .as_deref(),
        Some("asset_sun")
    );

    first.clock.tick();
    second.photos().delete_album(&summer.id).await.unwrap();
    exchange(&[&second, &first]).await;
    let state = synced_state(&first.db);
    assert_eq!(state, synced_state(&second.db));
    assert!(!state.albums[&summer.id][2].is_null());
    // The photo stays.
    assert!(state.assets["asset_sun"][asset_col::DELETED_AT].is_null());
}

#[tokio::test]
async fn interleaved_concurrent_edits_merge_per_field_with_the_newest_clock_winning() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first.add_asset("asset_x", "x.jpg").await;
    let home = first.drive().create_folder(folder("Inicio")).await.unwrap();
    exchange(&[&first, &second]).await;

    first.clock.tick();
    first
        .drive()
        .rename_asset(UpdateAssetCommand {
            asset_id: "asset_x".into(),
            filename: "from-laptop.jpg".into(),
        })
        .await
        .unwrap();
    first
        .drive()
        .rename_folder(RenameFolderCommand {
            folder_id: home.id.clone(),
            name: "Laptop".into(),
        })
        .await
        .unwrap();
    first.clock.tick();
    second
        .drive()
        .rename_asset(UpdateAssetCommand {
            asset_id: "asset_x".into(),
            filename: "from-desktop.jpg".into(),
        })
        .await
        .unwrap();
    second.photos().toggle_favorite("asset_x").await.unwrap();
    first.clock.tick();
    first
        .drive()
        .move_asset(MoveAssetCommand {
            asset_id: "asset_x".into(),
            folder_id: Some(home.id.clone()),
        })
        .await
        .unwrap();
    exchange(&[&first, &second]).await;
    exchange(&[&second, &first]).await;

    let state = synced_state(&first.db);
    assert_eq!(state, synced_state(&second.db));
    let asset = &state.assets["asset_x"];
    assert_eq!(asset[asset_col::FOLDER_ID], json!(home.id));
    assert_eq!(asset[asset_col::FILENAME], json!("from-desktop.jpg"));
    assert_eq!(asset[asset_col::FAVORITE], json!(true));
    assert_eq!(state.folders[&home.id][0], json!("Laptop"));
}

#[tokio::test]
async fn delete_versus_rename_restore_after_delete_and_terminal_purge() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first.add_asset("asset_doc", "doc.jpg").await;
    first.add_asset("asset_old", "old.jpg").await;
    exchange(&[&first, &second]).await;

    first.clock.tick();
    first.drive().delete_asset("asset_doc").await.unwrap();
    first.clock.tick();
    second
        .drive()
        .rename_asset(UpdateAssetCommand {
            asset_id: "asset_doc".into(),
            filename: "renamed.jpg".into(),
        })
        .await
        .unwrap();
    exchange(&[&first, &second]).await;
    exchange(&[&second, &first]).await;
    let state = synced_state(&first.db);
    assert_eq!(state, synced_state(&second.db));
    assert_eq!(state.assets["asset_doc"][asset_col::FILENAME], json!("renamed.jpg"));
    assert!(!state.assets["asset_doc"][asset_col::DELETED_AT].is_null());

    first.clock.tick();
    // A captured ORM-style update of `deleted_at`.
    second
        .db
        .transaction(|session| {
            session.update_where(
                "assets",
                &[("deleted_at", rusqlite::types::Value::Null)],
                "id = ?",
                &[rusqlite::types::Value::Text("asset_doc".into())],
            )?;
            Ok::<_, DbError>(())
        })
        .unwrap();
    exchange(&[&second, &first]).await;
    assert!(synced_state(&first.db).assets["asset_doc"][asset_col::DELETED_AT].is_null());
    assert_eq!(synced_state(&first.db), synced_state(&second.db));

    first.clock.tick();
    first.purge("assets", "id = 'asset_old'");
    first.clock.tick();
    second
        .drive()
        .rename_asset(UpdateAssetCommand {
            asset_id: "asset_old".into(),
            filename: "late-edit.jpg".into(),
        })
        .await
        .unwrap();
    exchange(&[&first, &second]).await;
    exchange(&[&second, &first]).await;
    for device in [&first, &second] {
        let state = synced_state(&device.db);
        assert!(!state.assets.contains_key("asset_old"));
        assert!(!state.blobs.contains_key("asset_old") && state.blobs.contains_key("blob_asset_old"));
        assert!(purged(device, "asset", "asset_old"));
    }
    assert_eq!(synced_state(&first.db), synced_state(&second.db));
}

#[tokio::test]
async fn concurrent_folder_moves_that_form_a_cycle_converge_without_a_cycle() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    let left = first.drive().create_folder(folder("A")).await.unwrap();
    let right = first.drive().create_folder(folder("B")).await.unwrap();
    exchange(&[&first, &second]).await;

    first.clock.tick();
    first
        .drive()
        .move_folder(MoveFolderCommand {
            folder_id: left.id.clone(),
            parent_id: Some(right.id.clone()),
        })
        .await
        .unwrap();
    first.clock.tick();
    second
        .drive()
        .move_folder(MoveFolderCommand {
            folder_id: right.id.clone(),
            parent_id: Some(left.id.clone()),
        })
        .await
        .unwrap();
    exchange(&[&first, &second]).await;
    exchange(&[&second, &first]).await;

    let state = synced_state(&first.db);
    assert_eq!(state, synced_state(&second.db));
    let parents: BTreeMap<String, Value> = state
        .folders
        .iter()
        .map(|(id, values)| (id.clone(), values[1].clone()))
        .collect();
    // The later move (B under A) is the one that closes the loop, so B goes back to the root everywhere.
    assert_eq!(
        parents,
        BTreeMap::from([(left.id.clone(), json!(right.id)), (right.id.clone(), Value::Null)])
    );
}

#[tokio::test]
async fn large_outbox_is_split_into_several_batches() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    let before = sync_message_ids(&first, SyncMessageKind::Batch).await.len();
    let now = bento_adapters::sync::mapping::to_db_datetime(&first.clock.now());
    first
        .db
        .transaction(|session| {
            for index in 0..600 {
                session.insert(
                    "folders",
                    &[
                        ("id", rusqlite::types::Value::Text(format!("folder_{index:04}"))),
                        ("name", rusqlite::types::Value::Text(format!("Carpeta {index}"))),
                        ("created_at", rusqlite::types::Value::Text(now.clone())),
                        ("updated_at", rusqlite::types::Value::Text(now.clone())),
                    ],
                )?;
            }
            Ok::<_, DbError>(())
        })
        .unwrap();
    let published = first.push().await;
    assert_eq!(published, 600);
    let batches = sync_message_ids(&first, SyncMessageKind::Batch).await;
    assert_eq!(batches.len() - before, 3);
    second.pull().await;
    assert_eq!(synced_state(&second.db).folders.len(), 600);
    assert_eq!(synced_state(&first.db), synced_state(&second.db));
}

/// The device's outbox whose `remove` fails while `crash` is set (the process dies after the post).
struct CrashingOutbox {
    inner: Arc<dyn SyncOutboxStorePort>,
    crash: AtomicBool,
}

#[async_trait]
impl SyncOutboxPort for CrashingOutbox {
    async fn pending(&self, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        self.inner.pending(limit).await
    }

    async fn remove(&self, seqs: &[i64]) -> Result<(), DomainError> {
        if self.crash.load(Ordering::SeqCst) {
            return Err(DomainError::simple("process_killed", "process killed"));
        }
        self.inner.remove(seqs).await
    }

    async fn stats(&self) -> Result<(i64, i64), DomainError> {
        self.inner.stats().await
    }

    async fn record(&self, operation: &SyncOperation) -> Result<(), DomainError> {
        self.inner.record(operation).await
    }
}

#[async_trait]
impl SyncOutboxStorePort for CrashingOutbox {
    async fn page(&self, after_seq: i64, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        self.inner.page(after_seq, limit).await
    }

    async fn backlog(&self, after_seq: i64) -> Result<OutboxBacklog, DomainError> {
        self.inner.backlog(after_seq).await
    }

    async fn clear(&self) -> Result<(), DomainError> {
        self.inner.clear().await
    }
}

#[tokio::test]
async fn crash_between_post_and_outbox_delete_resends_ops_that_peers_ignore() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut first, second) = make_pair(tmp.path(), &SyncClock::new()).await;
    let outbox = Arc::new(CrashingOutbox {
        inner: first.adapters.outbox.clone(),
        crash: AtomicBool::new(false),
    });
    first.rebuild_engine(EngineSetup {
        outbox: Some(outbox.clone()),
        ..EngineSetup::default()
    });

    first.drive().create_folder(folder("Una vez")).await.unwrap();
    outbox.crash.store(true, Ordering::SeqCst);
    let context = first.engine.prepare(first.context().await).await.unwrap();
    assert!(first.engine.flush(&context, true, None).await.is_err());
    outbox.crash.store(false, Ordering::SeqCst);
    assert_eq!(first.adapters.outbox.backlog(0).await.unwrap().count, 1);

    first.push().await;
    assert_eq!(first.adapters.outbox.backlog(0).await.unwrap().count, 0);
    second.pull().await;
    assert!(sync_message_ids(&first, SyncMessageKind::Batch).await.len() >= 2);
    let state = synced_state(&second.db);
    let names: Vec<&Value> = state.folders.values().map(|values| &values[0]).collect();
    assert_eq!(names, vec![&json!("Una vez")]);
    assert_eq!(state, synced_state(&first.db));
}

#[tokio::test]
async fn hold_rule_publishes_assets_only_with_their_remote_original() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first
        .add_asset_with("asset_pending", "pendiente.jpg", None, false)
        .await;
    first.store_local_original("asset_pending").await;
    let albums = first.photos().create_album(&album("Álbum")).await.unwrap();
    first
        .photos()
        .add_asset_to_album(&item(&albums.id, "asset_pending"))
        .await
        .unwrap();
    exchange(&[&first, &second]).await;
    let state = synced_state(&second.db);
    assert!(!state.assets.contains_key("asset_pending"));
    assert!(state.album_items.is_empty() && state.albums.contains_key(&albums.id));
    // Asset upsert + album item, both held.
    assert_eq!(first.adapters.outbox.backlog(0).await.unwrap().count, 2);

    first.clock.tick();
    // The local ref is replaced by the remote one.
    first.store_remote_original("asset_pending", None).await;
    exchange(&[&first, &second]).await;
    let state = synced_state(&second.db);
    assert!(state.assets.contains_key("asset_pending") && state.blobs.contains_key("blob_asset_pending"));
    assert_eq!(
        state.album_items,
        vec![(albums.id.clone(), "asset_pending".to_string())]
    );
    assert_eq!(first.adapters.outbox.backlog(0).await.unwrap().count, 0);
    assert_eq!(synced_state(&first.db), state);
}

#[tokio::test]
async fn initial_publish_sends_existing_local_library_once() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let cloud = tmp.path().join("cloud");
    let first = make_cloud_device(tmp.path(), &cloud, "laptop", &clock);
    let second = make_cloud_device(tmp.path(), &cloud, "desktop", &clock);

    let before_vault = first.drive().create_folder(folder("Antes del vault")).await.unwrap();
    first
        .add_asset_with("asset_local_era", "foto.jpg", Some(&before_vault.id), true)
        .await;
    // Capture is off before the vault is ready.
    assert_eq!(first.adapters.outbox.backlog(0).await.unwrap().count, 0);

    create_vault(&first).await;
    first.sync().await;
    join_vault(&second, &first).await;
    second.sync().await;
    assert_eq!(synced_state(&first.db), synced_state(&second.db));
    assert!(synced_state(&second.db).folders.contains_key(&before_vault.id));

    let batches = sync_message_ids(&first, SyncMessageKind::Batch).await.len();
    first.sync().await;
    assert_eq!(sync_message_ids(&first, SyncMessageKind::Batch).await.len(), batches);
}

#[tokio::test]
async fn snapshot_bootstrap_of_a_third_device_equals_the_others() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let cloud = tmp.path().join("cloud");
    let first = make_cloud_device(tmp.path(), &cloud, "laptop", &clock);
    let second = make_cloud_device(tmp.path(), &cloud, "desktop", &clock);
    let third = make_cloud_device(tmp.path(), &cloud, "tablet", &clock);

    create_vault(&first).await;
    join_vault(&second, &first).await;
    first.sync().await;
    second.sync().await;
    let docs = first.drive().create_folder(folder("Docs")).await.unwrap();
    first
        .add_asset_with("asset_one", "foto.jpg", Some(&docs.id), true)
        .await;
    second.add_asset("asset_two", "foto.jpg").await;
    exchange(&[&first, &second]).await;
    let trip = second.photos().create_album(&album("Viaje")).await.unwrap();
    second
        .photos()
        .add_asset_to_album(&item(&trip.id, "asset_one"))
        .await
        .unwrap();
    second
        .photos()
        .add_asset_to_album(&item(&trip.id, "asset_two"))
        .await
        .unwrap();
    second
        .photos()
        .remove_asset_from_album(&item(&trip.id, "asset_two"))
        .await
        .unwrap();
    first.add_asset("asset_gone", "foto.jpg").await;
    exchange(&[&first, &second]).await;
    first.purge("assets", "id = 'asset_gone'");
    exchange(&[&first, &second]).await;

    let context = first.context().await;
    assert!(first.engine.maybe_snapshot(&context, true).await.unwrap());
    let header = bento_ports::vault::VaultSessionPort::read_header(&*first.vault)
        .await
        .unwrap()
        .unwrap();
    assert!(header.snapshot.is_some());

    // Edits after the snapshot reach the new device through the tail.
    clock.tick();
    second
        .drive()
        .rename_folder(RenameFolderCommand {
            folder_id: docs.id.clone(),
            name: "Docs 2026".into(),
        })
        .await
        .unwrap();
    second.push().await;

    join_vault(&third, &first).await;
    third.sync().await;
    assert_eq!(third.adapters.state.get_value("bootstrap").await.unwrap(), None);
    first.pull().await;
    assert_eq!(synced_state(&third.db), synced_state(&first.db));
    assert_eq!(synced_state(&first.db), synced_state(&second.db));
    assert_eq!(synced_state(&third.db).folders[&docs.id][0], json!("Docs 2026"));
    assert!(purged(&third, "asset", "asset_gone"));

    clock.tick();
    third
        .drive()
        .rename_asset(UpdateAssetCommand {
            asset_id: "asset_two".into(),
            filename: "desde-tablet.jpg".into(),
        })
        .await
        .unwrap();
    exchange(&[&third, &first, &second]).await;
    assert_eq!(
        synced_state(&first.db).assets["asset_two"][asset_col::FILENAME],
        json!("desde-tablet.jpg")
    );
    assert_eq!(synced_state(&second.db), synced_state(&third.db));
}

#[tokio::test]
async fn idempotent_reapplication_of_a_batch() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first.drive().create_folder(folder("Uno")).await.unwrap();
    first.push().await;
    second.pull().await;
    let state = synced_state(&second.db);
    // Forget the cursor: re-applying the batch changes nothing.
    second
        .adapters
        .state
        .set_value("last_applied_message_id", "0")
        .await
        .unwrap();
    second.pull().await;
    assert_eq!(synced_state(&second.db), state);
}

#[tokio::test]
async fn keys_grant_updates_the_keyring_and_old_epoch_batches_after_rotation_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first.register().await;
    first.push().await;
    second.pull().await;
    let context = first.context().await;
    let old_keyring = context.keyring.clone();
    let crypto = crypto();
    let rotated = crypto.rotate_keyring(&old_keyring).unwrap();
    let message = build_keys_message(
        &*crypto,
        &first.vault.identity,
        &rotated,
        &BTreeMap::from([(second.device_id(), second.vault.identity.public_key.clone())]),
        &["dev_removed".to_string()],
    )
    .unwrap();
    first
        .runtime
        .transport
        .post_sync_document(&context.layout, SyncMessageKind::Keys, &message)
        .await
        .unwrap();
    bento_ports::vault::VaultSessionPort::update_keyring(&*first.vault, &rotated)
        .await
        .unwrap();

    // A removed device still holding epoch 1 posts after the rotation: rejected by the floor.
    let stale = SyncBatch::from_dict(&json!({
        "bento": "sync-batch",
        "v": 1,
        "batch": "stale-batch",
        "device": "dev_removed",
        "ops": [{
            "op": "op-stale",
            "hlc": "9999999999999999-000000-dev_removed",
            "device": "dev_removed",
            "entity": "folder",
            "id": "folder_evil",
            "kind": "upsert",
            "fields": {"name": "evil"},
        }],
    }))
    .unwrap();
    let envelope = crypto
        .seal_json(
            &old_keyring,
            SealPurpose::Sync,
            &Value::Object(stale.to_dict()),
            context.layout.vault_id.as_bytes(),
        )
        .unwrap();
    first
        .runtime
        .transport
        .post_sync_document(&context.layout, SyncMessageKind::Batch, &envelope)
        .await
        .unwrap();

    first.drive().create_folder(folder("Nueva época")).await.unwrap();
    first.push().await;
    second.pull().await;

    let keyring = second.vault.keyring().unwrap();
    assert_eq!(keyring.current_epoch, 2);
    assert_eq!(
        keyring.keys.keys().copied().collect::<BTreeSet<i64>>(),
        BTreeSet::from([1, 2])
    );
    let state = synced_state(&second.db);
    assert!(!state.folders.contains_key("folder_evil"));
    assert!(state.folders.values().any(|values| values[0] == json!("Nueva época")));
    let floor = second.adapters.state.get_value("epoch_floor").await.unwrap().unwrap();
    assert!(floor.contains("\"epoch\":2"), "{floor}");
}
