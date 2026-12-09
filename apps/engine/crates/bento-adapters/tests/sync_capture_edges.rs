//! Change capture edge cases on a temporary SQLite catalog: raw cipher-header pins, bulk updates of synced and local
//! columns, rollbacks, and the API and worker capturing at once on one catalog.
//!
//! Capture cases that the
//! inline tests of `src/sync/capture.rs` do not cover as strictly.

mod sync_db_support;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use bento_adapters::db::engine::{Database, DbError};
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::repositories::SQLiteFolderRepository;
use bento_adapters::sync::records::{CaptureConfig, OpWriter};
use bento_adapters::sync::{install_change_capture, install_change_capture_with};
use bento_domain::drive::Folder;
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use bento_domain::sync::{SyncEntity, SyncOpKind};
use bento_ports::repositories::{ClockPort, FolderRepositoryPort};
use chrono::{DateTime, Utc};
use rusqlite::TransactionBehavior;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};
use sync_db_support::*;

const DEVICE: &str = "dev_capture";

fn setup() -> TestDb {
    let test = TestDb::new();
    install_change_capture_with(&test.db, ticking_ms(), fixed_now());
    set_capture(&test.db, DEVICE);
    test
}

fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_owned())
}

fn fields(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn folder_fields(name: &str) -> Map<String, Value> {
    fields(json!({"name": name, "parent_id": null, "created_at": "2026-01-01T12:00:00+00:00", "deleted_at": null}))
}

fn op(entity: &str, id: &str, kind: &str, data: Map<String, Value>) -> OutboxRow {
    (entity.to_owned(), id.to_owned(), kind.to_owned(), data)
}

struct Clock;

impl ClockPort for Clock {
    fn now(&self) -> DateTime<Utc> {
        *NOW
    }
}

fn remote_blob(asset_id: &str, blob_id: &str) -> BlobRef {
    BlobRef {
        sha256: Some("b".repeat(64)),
        encryption: EncryptionMetadata {
            key_epoch: Some(1),
            format_version: 2,
            ..EncryptionMetadata::new(EncryptionMode::AesGcmStream)
        },
        parts: vec![BlobPart {
            index: 0,
            channel_id: "-1001".into(),
            message_id: "10".into(),
            size_bytes: 100,
        }],
        ..BlobRef::new(
            blob_id,
            Some(asset_id.to_string()),
            StorageBackend::Telegram,
            BlobKind::Original,
            format!("vault/{blob_id}"),
            300,
        )
        .unwrap()
    }
}

#[tokio::test]
async fn pinning_a_missing_cipher_header_is_local_and_never_overwrites() {
    let test = setup();
    test.write(|session| add_asset(session, "asset_1"));
    let catalog = SQLiteBlobRefCatalog::new(test.db.clone(), Arc::new(Clock));
    catalog.add(&remote_blob("asset_1", "blob_1")).await.unwrap();
    test.clear_outbox();
    assert!(catalog.pin_cipher_header("blob_1", &"h".repeat(43)).await.unwrap());
    assert!(!catalog.pin_cipher_header("blob_1", &"x".repeat(43)).await.unwrap());
    assert!(
        !catalog
            .pin_cipher_header("blob_missing", &"h".repeat(43))
            .await
            .unwrap()
    );
    let stored = catalog.get("blob_1").await.unwrap().unwrap();
    assert_eq!(stored.encryption.cipher_header_sha256, Some("h".repeat(43)));
    assert!(test.outbox().is_empty());
}

#[test]
fn bulk_updates_of_synced_columns_are_captured() {
    let test = setup();
    test.write(|session| add_asset(session, "asset_1"));
    test.clear_outbox();
    test.write(|session| {
        session
            .update_where(
                "assets",
                &[("favorite", SqlValue::Integer(1)), ("processing_state", text("failed"))],
                "id = ?",
                &[text("asset_1")],
            )
            .map(|_| ())
    });
    test.write(|session| {
        session
            .update_where(
                "assets",
                &[("processing_state", text("indexed"))],
                "id = ?",
                &[text("asset_1")],
            )
            .map(|_| ())
    });
    assert_eq!(
        test.outbox(),
        vec![op("asset", "asset_1", "upsert", fields(json!({"favorite": true})))]
    );
}

/// A flush between two changes cannot split them into two ops here: session
/// helpers have no flush, so only the "one transaction, final values" half applies (see the inline capture tests).
#[test]
fn a_rollback_drops_its_ops_and_its_pending_bulk_changes() {
    let test = setup();
    test.write(|session| add_folder(session, "folder_1", "A"));
    test.clear_outbox();
    let failed: Result<(), DbError> = test.db.transaction(|session| {
        session.delete_where("folders", "id = ?", &[text("folder_1")])?;
        add_folder(session, "folder_2", "B")?;
        Err(DbError::invalid("rolled back"))
    });
    assert!(failed.is_err());
    test.write(|session| add_folder(session, "folder_3", "C"));

    assert_eq!(
        test.outbox(),
        vec![op("folder", "folder_3", "upsert", folder_fields("C"))]
    );
    assert_eq!(test.count("SELECT count(*) FROM folders WHERE id = 'folder_1'"), 1);
    assert_eq!(test.count("SELECT count(*) FROM folders WHERE id = 'folder_2'"), 0);
    assert_eq!(
        test.count("SELECT count(*) FROM sync_purged WHERE space_id = 'personal' AND entity = 'folder'"),
        0
    );
    assert_eq!(
        test.count("SELECT count(*) FROM sync_field_clocks WHERE entity_id = 'folder_2'"),
        0
    );
}

#[test]
fn bulk_deletes_committed_without_a_flush_are_purged() {
    let test = setup();
    test.write(|session| add_folder(session, "folder_1", "A"));
    test.clear_outbox();
    test.write(|session| {
        session
            .delete_where("folders", "id = ?", &[text("folder_1")])
            .map(|_| ())
    });
    assert_eq!(test.outbox(), vec![op("folder", "folder_1", "purge", Map::new())]);
    assert_eq!(
        test.count(
            "SELECT count(*) FROM sync_purged WHERE space_id = 'personal' AND entity = 'folder' \
             AND entity_id = 'folder_1'"
        ),
        1
    );
}

/// API and worker are two processes on one catalog. The first ops after the vault attaches used to read `last_hlc`
/// unlocked: both inserted it and one transaction failed (an upload answered 500 after its asset was stored).
#[test]
fn api_and_worker_capturing_at_once_serialize_the_device_hlc() {
    let test = setup();
    let path = test.db.path().to_path_buf();

    // The worker: a write transaction emitting a device op, still open.
    let mut worker = rusqlite::Connection::open(&path).unwrap();
    worker.busy_timeout(Duration::from_secs(10)).unwrap();
    let transaction = worker
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    {
        let mut publish = OpWriter::new(
            &transaction,
            CaptureConfig {
                vault_id: "vlt_t".into(),
                device_id: DEVICE.into(),
            },
            ticking_ms(),
            fixed_now(),
        );
        publish
            .emit(
                SyncEntity::Device,
                DEVICE,
                SyncOpKind::Upsert,
                fields(json!({"name": "Laptop"})),
                PERSONAL_SPACE_ID,
            )
            .unwrap();
    }

    // The API: another handle on the same file with the default (wall clock) capture.
    let (stored, received) = mpsc::channel();
    let api_thread = std::thread::spawn(move || {
        let api = Database::open(&path).unwrap();
        install_change_capture(&api);
        let folder = Folder {
            id: "folder_api".into(),
            name: "Documentos".into(),
            parent_id: None,
            created_at: *NOW,
            updated_at: *NOW,
            deleted_at: None,
            space_id: PERSONAL_SPACE_ID.into(),
            pin_position: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(SQLiteFolderRepository::new(api).add(&folder));
        stored.send(result.map_err(|error| error.message)).unwrap();
    });
    // The worker's transaction holds the write lock: the API's captured write waits for it instead of reading
    // bookkeeping the worker is about to rewrite.
    assert!(received.recv_timeout(Duration::from_millis(300)).is_err());
    transaction.commit().unwrap();
    drop(worker);
    let result = received
        .recv_timeout(Duration::from_secs(10))
        .expect("the API write finishes");
    api_thread.join().unwrap();
    assert_eq!(result, Ok(()));

    let outbox: Vec<(String, String, String)> = test.conn(|conn| {
        let mut statement = conn
            .prepare("SELECT entity, entity_id, hlc FROM sync_outbox ORDER BY seq")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    });
    assert_eq!(
        outbox
            .iter()
            .map(|(entity, id, _)| (entity.as_str(), id.as_str()))
            .collect::<Vec<_>>(),
        vec![("device", DEVICE), ("folder", "folder_api")]
    );
    assert!(outbox[0].2 < outbox[1].2);
    assert_eq!(
        test.strings("SELECT value FROM sync_state WHERE key = 'last_hlc'"),
        vec![outbox[1].2.clone()]
    );
}
