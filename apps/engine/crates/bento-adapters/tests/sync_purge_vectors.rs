//! A synced asset purge deletes its chunk vectors explicitly, in every space, even without the FK cascade.
//!
//! Rust connections always enable
//! `PRAGMA foreign_keys`, so the test recreates `asset_embedding_chunks` without its foreign key instead.

mod sync_db_support;

use bento_adapters::search::sqlite_vec::pack_vector;
use bento_adapters::sync::mapping::format_datetime;
use bento_adapters::sync::{SQLiteSyncApplier, install_change_capture_with};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use rusqlite::types::Value as SqlValue;
use serde_json::json;
use sync_db_support::*;

const PEER: &str = "dev_peer";
const SPACE_A: &str = "model-a/3";
const SPACE_B: &str = "model-b/3";

fn op(entity_id: &str, ms: i64, purge: bool) -> SyncOperation {
    let fields = if purge {
        Default::default()
    } else {
        json!({
            "kind": "pdf",
            "mode": "drive",
            "folder_id": null,
            "filename": "factura.pdf",
            "original_filename": "factura.pdf",
            "mime_type": "application/pdf",
            "size_bytes": 10,
            "sha256": "b".repeat(64),
            "taken_at": null,
            "exif": null,
            "favorite": false,
            "created_at": format_datetime(&NOW),
            "deleted_at": null,
        })
        .as_object()
        .cloned()
        .unwrap()
    };
    SyncOperation {
        op_id: format!("op-{entity_id}-{ms}"),
        hlc: format!("{ms:016}-000000-{PEER}"),
        device_id: PEER.into(),
        entity: SyncEntity::Asset,
        entity_id: entity_id.into(),
        kind: if purge { SyncOpKind::Purge } else { SyncOpKind::Upsert },
        fields,
    }
}

fn chunk_rows(test: &TestDb, asset_id: &str) -> i64 {
    test.count(&format!(
        "SELECT COUNT(*) FROM asset_embedding_chunks WHERE asset_id = '{asset_id}'"
    ))
}

#[tokio::test]
async fn purge_deletes_chunk_vectors_of_every_space() {
    let test = TestDb::new();
    install_change_capture_with(&test.db, fixed_ms(1_000), fixed_now());
    set_capture(&test.db, "dev_local");
    // The same table without `FOREIGN KEY(asset_id) ... ON DELETE CASCADE`: no cascade can do the purge's work.
    test.exec(
        "DROP TABLE asset_embedding_chunks; \
         CREATE TABLE asset_embedding_chunks (space_id VARCHAR(160) NOT NULL, asset_id VARCHAR(64) NOT NULL, \
         chunk_no INTEGER NOT NULL, page INTEGER, vector BLOB NOT NULL, created_at DATETIME NOT NULL, \
         PRIMARY KEY (space_id, asset_id, chunk_no)); \
         CREATE INDEX ix_asset_embedding_chunks_asset_id ON asset_embedding_chunks (asset_id);",
    );
    let applier = SQLiteSyncApplier::with_clock(
        test.db.clone(),
        PERSONAL_SPACE_ID,
        None,
        None,
        fixed_ms(1_000),
        fixed_now(),
    );
    applier
        .apply_batch("batch-1", 1, &[op("asset_1", 10, false), op("asset_2", 11, false)])
        .await
        .unwrap();
    let vector = pack_vector(&[1.0, 0.0, 0.0]);
    test.conn(|conn| {
        for space_id in [SPACE_A, SPACE_B] {
            for asset_id in ["asset_1", "asset_2"] {
                for chunk_no in 0..2_i64 {
                    conn.execute(
                        "INSERT INTO asset_embedding_chunks (space_id, asset_id, chunk_no, page, vector, created_at) \
                         VALUES (?, ?, ?, ?, ?, ?)",
                        rusqlite::params_from_iter([
                            SqlValue::Text(space_id.into()),
                            SqlValue::Text(asset_id.into()),
                            SqlValue::Integer(chunk_no),
                            SqlValue::Integer(chunk_no + 1),
                            SqlValue::Blob(vector.clone()),
                            SqlValue::Text(format_datetime(&NOW)),
                        ]),
                    )
                    .unwrap();
                }
            }
        }
    });
    assert_eq!(chunk_rows(&test, "asset_1"), 4);

    assert_eq!(
        applier
            .apply_batch("batch-2", 2, &[op("asset_1", 50, true)])
            .await
            .unwrap(),
        1
    );

    assert_eq!(chunk_rows(&test, "asset_1"), 0);
    // Other assets keep their vectors.
    assert_eq!(chunk_rows(&test, "asset_2"), 4);
}
