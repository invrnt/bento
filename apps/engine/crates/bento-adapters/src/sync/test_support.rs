//! Test helpers of the sync adapters: an in-memory database with the tables they touch (Alembic head `0015`
//! column shapes), plus row helpers. Only compiled for tests.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use once_cell::sync::Lazy;
use rusqlite::Connection;
use serde_json::{Map, Value};

use super::capture::ChangeCapture;
use super::mapping::to_db_datetime;
use super::records::{Now, NowMs};

pub static NOW: Lazy<DateTime<Utc>> = Lazy::new(|| Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap());

pub fn now_text() -> String {
    to_db_datetime(&NOW)
}

pub const SCHEMA: &str = r#"
CREATE TABLE folders (
    id VARCHAR(64) PRIMARY KEY, name VARCHAR(255) NOT NULL,
    parent_id VARCHAR(64) REFERENCES folders(id) ON DELETE SET NULL,
    created_at DATETIME NOT NULL, updated_at DATETIME NOT NULL, deleted_at DATETIME,
    space_id VARCHAR(64) NOT NULL DEFAULT 'personal', added_by_user_id BIGINT, deleted_by_user_id BIGINT
);
CREATE TABLE assets (
    id VARCHAR(64) PRIMARY KEY, kind VARCHAR(32) NOT NULL, mode VARCHAR(32) NOT NULL,
    folder_id VARCHAR(64) REFERENCES folders(id) ON DELETE SET NULL,
    filename VARCHAR(512) NOT NULL, original_filename VARCHAR(512) NOT NULL, mime_type VARCHAR(255) NOT NULL,
    size_bytes INTEGER NOT NULL, sha256 VARCHAR(64) NOT NULL, taken_at DATETIME, exif JSON,
    processing_state VARCHAR(64) NOT NULL, favorite BOOLEAN NOT NULL DEFAULT 0,
    created_at DATETIME NOT NULL, updated_at DATETIME NOT NULL, deleted_at DATETIME, origin VARCHAR(32),
    taken_offset_min INTEGER, taken_local VARCHAR(26), taken_source VARCHAR(24), width INTEGER, height INTEGER,
    duration_ms INTEGER, gps_lat FLOAT, gps_lon FLOAT, camera_make VARCHAR(128), camera_model VARCHAR(128),
    media_subtype VARCHAR(24), motion_video_bytes BIGINT, thumbhash VARCHAR(64),
    placement VARCHAR(8) NOT NULL DEFAULT 'auto', rotation INTEGER NOT NULL DEFAULT 0, replaced_by VARCHAR(64),
    space_id VARCHAR(64) NOT NULL DEFAULT 'personal', added_by_user_id BIGINT, deleted_by_user_id BIGINT
);
CREATE TABLE asset_sources (
    asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE, device_id VARCHAR(64) NOT NULL,
    kind VARCHAR(24) NOT NULL, label VARCHAR(255) NOT NULL DEFAULT '', bucket_kind VARCHAR(24),
    added_at DATETIME NOT NULL, PRIMARY KEY (asset_id, device_id, kind, label)
);
CREATE TABLE albums (
    id VARCHAR(64) PRIMARY KEY, title VARCHAR(255) NOT NULL, created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL, deleted_at DATETIME, cover_asset_id VARCHAR(64),
    space_id VARCHAR(64) NOT NULL DEFAULT 'personal', added_by_user_id BIGINT, deleted_by_user_id BIGINT
);
CREATE TABLE album_assets (
    album_id VARCHAR(64) NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
    asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    created_at DATETIME NOT NULL, PRIMARY KEY (album_id, asset_id)
);
CREATE TABLE blob_refs (
    id VARCHAR(64) PRIMARY KEY, asset_id VARCHAR(64) REFERENCES assets(id) ON DELETE SET NULL,
    backend VARCHAR(32) NOT NULL, kind VARCHAR(32) NOT NULL, object_key VARCHAR(1024) NOT NULL,
    size_bytes INTEGER NOT NULL, sha256 VARCHAR(64), chat_id VARCHAR(128), message_id VARCHAR(128),
    file_id VARCHAR(512), file_unique_id VARCHAR(512), encryption_mode VARCHAR(32) NOT NULL DEFAULT 'none',
    encryption_key_id VARCHAR(128), encryption_nonce VARCHAR(64), encryption_tag VARCHAR(64),
    created_at DATETIME NOT NULL, key_epoch INTEGER, format_version INTEGER NOT NULL DEFAULT 1,
    cipher_header_sha256 VARCHAR(64), remote_deleted_at DATETIME,
    space_id VARCHAR(64) NOT NULL DEFAULT 'personal'
);
CREATE TABLE blob_parts (
    blob_ref_id VARCHAR(64) NOT NULL REFERENCES blob_refs(id) ON DELETE CASCADE, part_index INTEGER NOT NULL,
    channel_id VARCHAR(128) NOT NULL, message_id VARCHAR(128) NOT NULL, size_bytes BIGINT NOT NULL,
    PRIMARY KEY (blob_ref_id, part_index)
);
CREATE TABLE thumbnails (
    id VARCHAR(64) PRIMARY KEY, asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    blob_ref_id VARCHAR(64) REFERENCES blob_refs(id) ON DELETE SET NULL, width INTEGER, height INTEGER,
    created_at DATETIME NOT NULL
);
CREATE TABLE thumbnail_packs (
    id VARCHAR(64) PRIMARY KEY, blob_ref_id VARCHAR(64) REFERENCES blob_refs(id) ON DELETE SET NULL,
    min_taken_local VARCHAR(32), max_taken_local VARCHAR(32), entry_count INTEGER NOT NULL DEFAULT 0,
    created_at DATETIME NOT NULL, deleted_at DATETIME, space_id VARCHAR(64) NOT NULL DEFAULT 'personal'
);
CREATE TABLE thumbnail_pack_entries (
    pack_id VARCHAR(64) NOT NULL REFERENCES thumbnail_packs(id) ON DELETE CASCADE, asset_id VARCHAR(64) NOT NULL,
    width INTEGER, height INTEGER, format VARCHAR(16), payload_offset INTEGER, byte_offset INTEGER,
    byte_length INTEGER, PRIMARY KEY (pack_id, asset_id)
);
CREATE TABLE asset_text (
    id VARCHAR(64) PRIMARY KEY, asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    source VARCHAR(32) NOT NULL, text TEXT NOT NULL, language VARCHAR(32), created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL
);
CREATE TABLE asset_ocr_checks (
    asset_id VARCHAR(64) PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE, checked_at DATETIME NOT NULL
);
CREATE TABLE asset_embeddings (
    id VARCHAR(64) PRIMARY KEY, asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    provider VARCHAR(128) NOT NULL, vector_ref VARCHAR(256) NOT NULL, dimensions INTEGER NOT NULL,
    created_at DATETIME NOT NULL, space_id VARCHAR(160) NOT NULL
);
CREATE TABLE asset_embedding_chunks (
    space_id VARCHAR(160) NOT NULL, asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    chunk_no INTEGER NOT NULL, page INTEGER, vector BLOB NOT NULL, created_at DATETIME NOT NULL,
    PRIMARY KEY (space_id, asset_id, chunk_no)
);
CREATE TABLE embedding_spaces (
    id VARCHAR(160) PRIMARY KEY, model_id VARCHAR(64) NOT NULL, revision VARCHAR(64) NOT NULL,
    dims INTEGER NOT NULL, modalities JSON NOT NULL, state VARCHAR(16) NOT NULL, created_at DATETIME NOT NULL,
    activated_at DATETIME
);
CREATE TABLE pdf_pages (
    id VARCHAR(64) PRIMARY KEY, asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    page_number INTEGER NOT NULL, text TEXT, created_at DATETIME NOT NULL
);
CREATE TABLE ocr_blocks (
    id VARCHAR(64) PRIMARY KEY, asset_id VARCHAR(64) NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    page_number INTEGER, text TEXT NOT NULL, confidence FLOAT, created_at DATETIME NOT NULL
);
CREATE TABLE jobs (
    id VARCHAR(64) PRIMARY KEY, type VARCHAR(64) NOT NULL, status VARCHAR(32) NOT NULL, priority INTEGER NOT NULL,
    payload JSON NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, max_attempts INTEGER NOT NULL,
    abandoned INTEGER NOT NULL DEFAULT 0, asset_id VARCHAR(64) REFERENCES assets(id) ON DELETE SET NULL,
    locked_by VARCHAR(128), locked_at DATETIME, run_after DATETIME, error TEXT, created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL
);
CREATE TABLE sync_outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, op_id VARCHAR(64) NOT NULL UNIQUE, hlc VARCHAR(96) NOT NULL,
    entity VARCHAR(32) NOT NULL, entity_id VARCHAR(160) NOT NULL, kind VARCHAR(16) NOT NULL, fields JSON NOT NULL,
    size_bytes INTEGER NOT NULL, created_at DATETIME NOT NULL, space_id VARCHAR(64) NOT NULL DEFAULT 'personal'
);
CREATE TABLE sync_field_clocks (
    space_id VARCHAR(64) NOT NULL, entity VARCHAR(32) NOT NULL, entity_id VARCHAR(160) NOT NULL,
    field VARCHAR(64) NOT NULL, hlc VARCHAR(96) NOT NULL, PRIMARY KEY (space_id, entity, entity_id, field)
);
CREATE TABLE sync_purged (
    space_id VARCHAR(64) NOT NULL, entity VARCHAR(32) NOT NULL, entity_id VARCHAR(160) NOT NULL,
    hlc VARCHAR(96) NOT NULL, purged_at DATETIME NOT NULL, PRIMARY KEY (space_id, entity, entity_id)
);
CREATE TABLE sync_applied_batches (
    space_id VARCHAR(64) NOT NULL, batch_id VARCHAR(64) NOT NULL, message_id BIGINT NOT NULL,
    applied_at DATETIME NOT NULL, PRIMARY KEY (space_id, batch_id)
);
CREATE TABLE sync_state (key VARCHAR(128) PRIMARY KEY, value TEXT NOT NULL, updated_at DATETIME NOT NULL);
CREATE TABLE space_sync_state (
    space_id VARCHAR(64) NOT NULL, key VARCHAR(128) NOT NULL, value TEXT NOT NULL, updated_at DATETIME NOT NULL,
    PRIMARY KEY (space_id, key)
);
CREATE TABLE devices (
    id VARCHAR(64) PRIMARY KEY, name VARCHAR(255) NOT NULL, platform VARCHAR(32) NOT NULL,
    public_key VARCHAR(128) NOT NULL, telegram_auth_hash BIGINT, added_at DATETIME NOT NULL,
    last_seen_at DATETIME, removed_at DATETIME, is_current BOOLEAN NOT NULL DEFAULT 0, introduced_by VARCHAR(64),
    first_seen_at DATETIME, reviewed_at DATETIME
);
"#;

/// A fresh in-memory database with the sync-relevant schema and foreign keys on.
pub fn memory_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn
}

/// Mark the vault ready on this device (`sync_state["capture"]`).
pub fn set_capture(conn: &Connection, device_id: &str) {
    let value = serde_json::json!({"vault_id": "vlt_t", "device_id": device_id}).to_string();
    conn.execute(
        "INSERT OR REPLACE INTO sync_state (key, value, updated_at) VALUES ('capture', ?, ?)",
        [value, now_text()],
    )
    .unwrap();
}

/// A clock ticking 10 ms per call from 1000 ms.
pub fn ticking_ms() -> NowMs {
    let counter = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
    Arc::new(move || counter.fetch_add(10, std::sync::atomic::Ordering::SeqCst))
}

pub fn fixed_now() -> Now {
    Arc::new(|| *NOW)
}

/// Run `f` in one transaction and commit it the way the database layer does (capture before commit).
pub fn commit(conn: &Connection, capture: &ChangeCapture, f: impl FnOnce(&Connection)) {
    let tx = conn.unchecked_transaction().unwrap();
    f(&tx);
    capture.before_commit(&tx).unwrap();
    tx.commit().unwrap();
}

/// Outbox rows as (entity, entity_id, kind, fields).
pub fn outbox(conn: &Connection) -> Vec<(String, String, String, Map<String, Value>)> {
    let mut statement = conn.prepare("SELECT entity, entity_id, kind, fields FROM sync_outbox ORDER BY seq").unwrap();
    statement
        .query_map([], |row| {
            let fields: String = row.get(3)?;
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, serde_json::from_str::<Map<String, Value>>(&fields).unwrap()))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

pub fn clear_outbox(conn: &Connection) {
    conn.execute("DELETE FROM sync_outbox", []).unwrap();
}

pub fn insert_folder(conn: &Connection, id: &str, name: &str) {
    conn.execute(
        "INSERT INTO folders (id, name, created_at, updated_at) VALUES (?, ?, ?, ?)",
        [id, name, &now_text(), &now_text()],
    )
    .unwrap();
}

pub fn insert_asset(conn: &Connection, id: &str) {
    conn.execute(
        "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
         processing_state, favorite, created_at, updated_at) \
         VALUES (?, 'pdf', 'drive', 'receipt.pdf', 'receipt.pdf', 'application/pdf', 128, ?, 'indexed', 0, ?, ?)",
        [id, &"a".repeat(64), &now_text(), &now_text()],
    )
    .unwrap();
}

/// A blob ref with `parts` parts on channel -1001 (message ids 10, 11, ...).
pub fn insert_blob(conn: &Connection, id: &str, asset_id: &str, backend: &str, kind: &str, parts: i64) {
    conn.execute(
        "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, encryption_mode, \
         key_epoch, format_version, created_at) VALUES (?, ?, ?, ?, ?, 300, ?, 'aes_gcm_stream', 1, 2, ?)",
        [id, asset_id, backend, kind, &format!("vault/{id}"), &"b".repeat(64), &now_text()],
    )
    .unwrap();
    replace_parts(conn, id, parts);
}

pub fn replace_parts(conn: &Connection, blob_id: &str, parts: i64) {
    conn.execute("DELETE FROM blob_parts WHERE blob_ref_id = ?", [blob_id]).unwrap();
    for index in 0..parts {
        conn.execute(
            "INSERT INTO blob_parts (blob_ref_id, part_index, channel_id, message_id, size_bytes) \
             VALUES (?, ?, '-1001', ?, 100)",
            rusqlite::params![blob_id, index, (10 + index).to_string()],
        )
        .unwrap();
    }
}
