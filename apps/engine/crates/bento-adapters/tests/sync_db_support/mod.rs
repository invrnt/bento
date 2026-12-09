//! Catalog helpers for the sync adapter tests in `tests/`: a copy of `src/sync/test_support.rs` on the public API
//! (integration test binaries cannot see `#[cfg(test)]` items of the crate). Include with `mod sync_db_support;`.
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::{DateTime, TimeZone, Utc};
use once_cell::sync::Lazy;
use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value};
use tempfile::TempDir;

use bento_adapters::db::engine::{Database, DbError, SCHEMA_SQL, Session};

use bento_adapters::sync::mapping::to_db_datetime;
use bento_adapters::sync::records::{Now, NowMs};

pub static NOW: Lazy<DateTime<Utc>> = Lazy::new(|| Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap());

pub type OutboxRow = (String, String, String, Map<String, Value>);

pub fn now_text() -> String {
    to_db_datetime(&NOW)
}

/// An in-memory connection with the catalog schema (for connection-level helpers).
pub fn memory_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    conn.execute_batch(SCHEMA_SQL).unwrap();
    conn
}

/// A clock ticking 10 ms per call from 1000 ms.
pub fn ticking_ms() -> NowMs {
    let counter = Arc::new(AtomicI64::new(1_000));
    Arc::new(move || counter.fetch_add(10, Ordering::SeqCst))
}

pub fn fixed_ms(value: i64) -> NowMs {
    Arc::new(move || value)
}

pub fn fixed_now() -> Now {
    Arc::new(|| *NOW)
}

/// A catalog in a temporary directory.
pub struct TestDb {
    _dir: TempDir,
    pub db: Database,
}

impl TestDb {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("bento.sqlite3")).unwrap();
        Self { _dir: dir, db }
    }

    /// One committed session (hooks run before commit).
    pub fn write(&self, f: impl FnOnce(&mut Session<'_>) -> Result<(), DbError>) {
        self.db.transaction(f).unwrap();
    }

    /// Raw SQL in autocommit mode (never captured).
    pub fn exec(&self, sql: &str) {
        self.db
            .with_conn(|conn| conn.execute_batch(sql).map_err(DbError::from))
            .unwrap();
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db
            .with_conn(|conn| conn.query_row(sql, [], |row| row.get(0)).map_err(DbError::from))
            .unwrap()
    }

    pub fn strings(&self, sql: &str) -> Vec<String> {
        self.db
            .with_conn(|conn| {
                let mut statement = conn.prepare(sql)?;
                let rows = statement.query_map([], |row| row.get::<_, Option<String>>(0))?;
                Ok(rows
                    .map(|row| row.map(|value| value.unwrap_or_default()))
                    .collect::<Result<Vec<_>, _>>()?)
            })
            .unwrap()
    }

    /// Outbox rows as (entity, entity_id, kind, fields).
    pub fn outbox(&self) -> Vec<OutboxRow> {
        self.db
            .with_conn(|conn| {
                let mut statement =
                    conn.prepare("SELECT entity, entity_id, kind, fields FROM sync_outbox ORDER BY seq")?;
                let rows = statement.query_map([], |row| {
                    let fields: String = row.get(3)?;
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        serde_json::from_str::<Map<String, Value>>(&fields).unwrap_or_default(),
                    ))
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .unwrap()
    }

    pub fn clear_outbox(&self) {
        self.exec("DELETE FROM sync_outbox");
    }

    pub fn conn<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        self.db.with_conn(|conn| Ok(f(conn))).unwrap()
    }
}

/// Mark the vault ready on this device (`sync_state["capture"]`).
pub fn set_capture(db: &Database, device_id: &str) {
    let value = serde_json::json!({"vault_id": "vlt_t", "device_id": device_id}).to_string();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO sync_state (key, value, updated_at) VALUES ('capture', ?, ?)",
            [value, now_text()],
        )?;
        Ok(())
    })
    .unwrap();
}

fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_owned())
}

pub fn add_folder(session: &mut Session<'_>, id: &str, name: &str) -> Result<(), DbError> {
    session.insert(
        "folders",
        &[
            ("id", text(id)),
            ("name", text(name)),
            ("created_at", text(&now_text())),
            ("updated_at", text(&now_text())),
        ],
    )
}

pub fn add_asset(session: &mut Session<'_>, id: &str) -> Result<(), DbError> {
    session.insert(
        "assets",
        &[
            ("id", text(id)),
            ("kind", text("pdf")),
            ("mode", text("drive")),
            ("filename", text("receipt.pdf")),
            ("original_filename", text("receipt.pdf")),
            ("mime_type", text("application/pdf")),
            ("size_bytes", SqlValue::Integer(128)),
            ("sha256", text(&"a".repeat(64))),
            ("processing_state", text("indexed")),
            ("favorite", SqlValue::Integer(0)),
            ("created_at", text(&now_text())),
            ("updated_at", text(&now_text())),
        ],
    )
}

pub fn add_album(session: &mut Session<'_>, id: &str, title: &str) -> Result<(), DbError> {
    session.insert(
        "albums",
        &[
            ("id", text(id)),
            ("title", text(title)),
            ("created_at", text(&now_text())),
            ("updated_at", text(&now_text())),
        ],
    )
}

pub fn add_album_item(session: &mut Session<'_>, album_id: &str, asset_id: &str, at: &str) -> Result<(), DbError> {
    session.insert(
        "album_assets",
        &[
            ("album_id", text(album_id)),
            ("asset_id", text(asset_id)),
            ("created_at", text(at)),
        ],
    )
}

/// A blob ref with `parts` parts on channel -1001 (message ids 10, 11, ...).
pub fn add_blob(
    session: &mut Session<'_>,
    id: &str,
    asset_id: &str,
    backend: &str,
    kind: &str,
    parts: i64,
) -> Result<(), DbError> {
    session.insert(
        "blob_refs",
        &[
            ("id", text(id)),
            ("asset_id", text(asset_id)),
            ("backend", text(backend)),
            ("kind", text(kind)),
            ("object_key", text(&format!("vault/{id}"))),
            ("size_bytes", SqlValue::Integer(300)),
            ("sha256", text(&"b".repeat(64))),
            ("encryption_mode", text("aes_gcm_stream")),
            ("key_epoch", SqlValue::Integer(1)),
            ("format_version", SqlValue::Integer(2)),
            ("created_at", text(&now_text())),
        ],
    )?;
    set_parts(session, id, parts)
}

pub fn set_parts(session: &mut Session<'_>, blob_id: &str, parts: i64) -> Result<(), DbError> {
    session.delete_where("blob_parts", "blob_ref_id = ?", &[text(blob_id)])?;
    for index in 0..parts {
        session.insert(
            "blob_parts",
            &[
                ("blob_ref_id", text(blob_id)),
                ("part_index", SqlValue::Integer(index)),
                ("channel_id", text("-1001")),
                ("message_id", text(&(10 + index).to_string())),
                ("size_bytes", SqlValue::Integer(100)),
            ],
        )?;
    }
    Ok(())
}
