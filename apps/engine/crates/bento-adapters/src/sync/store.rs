//! SQLite adapters for sync state, the HLC source, the outbox, and the hold-rule asset lookup.
//!
//! State, applied batches and the outbox are per space (`space_id`, default the personal space); the HLC and the
//! hold-rule lookup are device-wide.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};

use bento_domain::errors::{DomainError, VAULT_NOT_READY};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{Hlc, SyncEntity, SyncOpKind, SyncOperation};
use bento_ports::sync::{
    AssetHoldState, HlcSourcePort, OutboxBacklog, OutboxEntry, SyncOutboxPort, SyncStateRepositoryPort,
};

use crate::db::engine::Database;

use super::mapping::{TELEGRAM_BACKEND, parse_db_datetime};
use super::records::{
    HlcCursor, Now, NowMs, OpWriter, asset_space, delete_state, get_state, internal_error, load_capture_config,
    put_state, run_blocking, session_scope, sql_error, system_now_fn, system_now_ms_fn,
};

const CHUNK: usize = 500;
/// `BlobKind::Original` (`bento_domain::storage`).
const ORIGINAL_KIND: &str = "original";

/// `SyncStateStorePort` of one space: space-scoped keys (`domain.sync_state.is_space_scoped`) in
/// `space_sync_state`, device-wide keys in `sync_state`, and that space's `sync_applied_batches`.
#[derive(Clone)]
pub struct SQLiteSyncStateStore {
    db: Database,
    space_id: String,
    now: Now,
}

impl SQLiteSyncStateStore {
    /// The personal space's store.
    pub fn new(db: Database) -> Self {
        Self::for_space(db, PERSONAL_SPACE_ID)
    }

    pub fn for_space(db: Database, space_id: &str) -> Self {
        Self::with_clock(db, space_id, system_now_fn())
    }

    pub fn with_clock(db: Database, space_id: &str, now: Now) -> Self {
        Self {
            db,
            space_id: space_id.to_owned(),
            now,
        }
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    pub async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
        let (key, space) = (key.to_owned(), self.space_id.clone());
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| get_state(conn, &key, &space))
        })
        .await
    }

    pub async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        let (key, value, space, now) = (key.to_owned(), value.to_owned(), self.space_id.clone(), (self.now)());
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| put_state(conn, &key, &value, &now, &space))
        })
        .await
    }

    pub async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
        let (key, space) = (key.to_owned(), self.space_id.clone());
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| delete_state(conn, &key, &space))
        })
        .await
    }

    pub async fn is_batch_applied(&self, batch_id: &str) -> Result<bool, DomainError> {
        let (batch_id, space) = (batch_id.to_owned(), self.space_id.clone());
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.query_row(
                    "SELECT 1 FROM sync_applied_batches WHERE space_id = ? AND batch_id = ?",
                    [&space, &batch_id],
                    |_| Ok(()),
                )
                .optional()
                .map(|found| found.is_some())
                .map_err(sql_error)
            })
        })
        .await
    }
}

#[async_trait]
impl SyncStateRepositoryPort for SQLiteSyncStateStore {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
        SQLiteSyncStateStore::get_value(self, key).await
    }

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        SQLiteSyncStateStore::set_value(self, key, value).await
    }

    async fn is_batch_applied(&self, batch_id: &str) -> Result<bool, DomainError> {
        SQLiteSyncStateStore::is_batch_applied(self, batch_id).await
    }
}

/// `HlcSourcePort`: the device HLC persisted in `sync_state["last_hlc"]`, shared by API and worker.
#[derive(Clone)]
pub struct SQLiteHlcSource {
    db: Database,
    now_ms: NowMs,
    now: Now,
}

impl SQLiteHlcSource {
    pub fn new(db: Database) -> Self {
        Self::with_clock(db, system_now_ms_fn(), system_now_fn())
    }

    pub fn with_clock(db: Database, now_ms: NowMs, now: Now) -> Self {
        Self { db, now_ms, now }
    }

    pub async fn next(&self) -> Result<String, DomainError> {
        let (now_ms, now) = (self.now_ms.clone(), self.now.clone());
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| cursor(conn, now_ms, now)?.tick(""))
        })
        .await
    }

    pub async fn observe(&self, remote_hlc: &str) -> Result<(), DomainError> {
        Hlc::parse(remote_hlc)?;
        let (remote, now_ms, now) = (remote_hlc.to_owned(), self.now_ms.clone(), self.now.clone());
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| cursor(conn, now_ms, now)?.observe(&remote).map(|_| ()))
        })
        .await
    }
}

fn cursor(conn: &Connection, now_ms: NowMs, now: Now) -> Result<HlcCursor<'_>, DomainError> {
    let config = load_capture_config(conn)?
        .ok_or_else(|| DomainError::simple(VAULT_NOT_READY, "Sync is not attached to a vault on this device"))?;
    Ok(HlcCursor::new(conn, &config.device_id, now_ms, now))
}

#[async_trait]
impl HlcSourcePort for SQLiteHlcSource {
    async fn next(&self) -> Result<String, DomainError> {
        SQLiteHlcSource::next(self).await
    }

    async fn observe(&self, remote_hlc: &str) -> Result<(), DomainError> {
        SQLiteHlcSource::observe(self, remote_hlc).await
    }
}

/// `SyncOutboxStorePort` over the `sync_outbox` rows of one space.
#[derive(Clone)]
pub struct SQLiteSyncOutbox {
    db: Database,
    space_id: String,
    now_ms: NowMs,
    now: Now,
}

impl SQLiteSyncOutbox {
    /// The personal space's outbox.
    pub fn new(db: Database) -> Self {
        Self::for_space(db, PERSONAL_SPACE_ID)
    }

    pub fn for_space(db: Database, space_id: &str) -> Self {
        Self::with_clock(db, space_id, system_now_ms_fn(), system_now_fn())
    }

    pub fn with_clock(db: Database, space_id: &str, now_ms: NowMs, now: Now) -> Self {
        Self {
            db,
            space_id: space_id.to_owned(),
            now_ms,
            now,
        }
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    /// Default: `limit = 256`.
    pub async fn pending(&self, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        self.page(0, limit).await
    }

    /// Defaults: `after_seq = 0`, `limit = 500`.
    pub async fn page(&self, after_seq: i64, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        let space = self.space_id.clone();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let mut statement = conn
                    .prepare(
                        "SELECT seq, op_id, hlc, entity, entity_id, kind, fields, size_bytes FROM sync_outbox \
                         WHERE space_id = ? AND seq > ? ORDER BY seq LIMIT ?",
                    )
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map(rusqlite::params![space, after_seq, limit.max(1)], |row| {
                        Ok(RawEntry {
                            seq: row.get(0)?,
                            op_id: row.get(1)?,
                            hlc: row.get(2)?,
                            entity: row.get(3)?,
                            entity_id: row.get(4)?,
                            kind: row.get(5)?,
                            fields: row.get(6)?,
                            size_bytes: row.get(7)?,
                        })
                    })
                    .map_err(sql_error)?;
                let mut entries = Vec::new();
                for row in rows {
                    entries.push(entry(row.map_err(sql_error)?)?);
                }
                Ok(entries)
            })
        })
        .await
    }

    pub async fn remove(&self, seqs: &[i64]) -> Result<(), DomainError> {
        if seqs.is_empty() {
            return Ok(());
        }
        let (seqs, space) = (seqs.to_vec(), self.space_id.clone());
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                for chunk in seqs.chunks(CHUNK) {
                    let placeholders = vec!["?"; chunk.len()].join(", ");
                    let mut params: Vec<SqlValue> = vec![SqlValue::Text(space.clone())];
                    params.extend(chunk.iter().map(|seq| SqlValue::Integer(*seq)));
                    conn.execute(
                        &format!("DELETE FROM sync_outbox WHERE space_id = ? AND seq IN ({placeholders})"),
                        rusqlite::params_from_iter(params.iter()),
                    )
                    .map_err(sql_error)?;
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn stats(&self) -> Result<(i64, i64), DomainError> {
        let backlog = self.backlog(0).await?;
        Ok((backlog.count, backlog.oldest_age_ms))
    }

    /// Default: `after_seq = 0`.
    pub async fn backlog(&self, after_seq: i64) -> Result<OutboxBacklog, DomainError> {
        let space = self.space_id.clone();
        let (count, oldest, total, max_seq) = run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.query_row(
                    "SELECT count(seq), min(created_at), coalesce(sum(size_bytes), 0), coalesce(max(seq), 0) \
                     FROM sync_outbox WHERE space_id = ? AND seq > ?",
                    rusqlite::params![space, after_seq],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, i64>(3)?,
                        ))
                    },
                )
                .map_err(sql_error)
            })
        })
        .await?;
        let mut age = 0;
        if let Some(oldest) = oldest.as_deref().and_then(parse_db_datetime) {
            age = ((self.now)() - oldest).num_milliseconds().max(0);
        }
        Ok(OutboxBacklog {
            count,
            oldest_age_ms: age,
            total_bytes: total,
            max_seq,
        })
    }

    pub async fn record(&self, operation: &SyncOperation) -> Result<(), DomainError> {
        let (operation, space, now_ms, now) = (
            operation.clone(),
            self.space_id.clone(),
            self.now_ms.clone(),
            self.now.clone(),
        );
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| record_op(conn, &space, &operation, now_ms, now))
        })
        .await
    }

    /// Drop this space's pending ops (never another space's).
    pub async fn clear(&self) -> Result<(), DomainError> {
        let space = self.space_id.clone();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.execute("DELETE FROM sync_outbox WHERE space_id = ?", [&space])
                    .map(|_| ())
                    .map_err(sql_error)
            })
        })
        .await
    }
}

/// `SyncOutboxPort::record` inside the caller's transaction: queue `operation` (once per `op_id`) in `space_id`'s
/// outbox. Nothing is queued before change capture is installed.
pub(crate) fn record_op(
    conn: &Connection,
    space_id: &str,
    operation: &SyncOperation,
    now_ms: NowMs,
    now: Now,
) -> Result<(), DomainError> {
    let Some(config) = load_capture_config(conn)? else {
        return Ok(());
    };
    let existing = conn
        .query_row(
            "SELECT seq FROM sync_outbox WHERE op_id = ?",
            [&operation.op_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(sql_error)?;
    if existing.is_some() {
        return Ok(());
    }
    let space_id = op_space(conn, space_id, operation)?;
    let mut writer = OpWriter::new(conn, config, now_ms, now);
    writer.hlc.observe(&operation.hlc)?;
    writer.write(operation, &space_id)
}

/// Explicit ops go to their entity's space: `asset_index` to its asset's, `device` to the personal one.
fn op_space(conn: &Connection, space_id: &str, operation: &SyncOperation) -> Result<String, DomainError> {
    match operation.entity {
        SyncEntity::AssetIndex => asset_space(conn, Some(&operation.entity_id)),
        SyncEntity::Device => Ok(PERSONAL_SPACE_ID.to_owned()),
        _ => Ok(space_id.to_owned()),
    }
}

#[async_trait]
impl SyncOutboxPort for SQLiteSyncOutbox {
    async fn pending(&self, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        SQLiteSyncOutbox::pending(self, limit).await
    }

    async fn remove(&self, seqs: &[i64]) -> Result<(), DomainError> {
        SQLiteSyncOutbox::remove(self, seqs).await
    }

    async fn stats(&self) -> Result<(i64, i64), DomainError> {
        SQLiteSyncOutbox::stats(self).await
    }

    async fn record(&self, operation: &SyncOperation) -> Result<(), DomainError> {
        SQLiteSyncOutbox::record(self, operation).await
    }
}

/// `HoldStatePort`: whether each asset exists and has an original stored in Telegram.
#[derive(Clone)]
pub struct SQLiteHoldState {
    db: Database,
}

impl SQLiteHoldState {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn asset_states(
        &self,
        asset_ids: &HashSet<String>,
    ) -> Result<HashMap<String, AssetHoldState>, DomainError> {
        let mut wanted: Vec<String> = asset_ids.iter().cloned().collect();
        wanted.sort();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let mut states: HashMap<String, AssetHoldState> =
                    wanted.iter().map(|asset_id| (asset_id.clone(), AssetHoldState::Missing)).collect();
                for chunk in wanted.chunks(CHUNK) {
                    let placeholders = vec!["?"; chunk.len()].join(", ");
                    for asset_id in strings(conn, &format!("SELECT id FROM assets WHERE id IN ({placeholders})"), chunk)? {
                        states.insert(asset_id, AssetHoldState::Local);
                    }
                    let mut params: Vec<String> = chunk.to_vec();
                    params.push(ORIGINAL_KIND.to_owned());
                    params.push(TELEGRAM_BACKEND.to_owned());
                    let remote = strings(
                        conn,
                        &format!(
                            "SELECT asset_id FROM blob_refs WHERE asset_id IN ({placeholders}) AND kind = ? AND backend = ?"
                        ),
                        &params,
                    )?;
                    for asset_id in remote {
                        if states.get(&asset_id) == Some(&AssetHoldState::Local) {
                            states.insert(asset_id, AssetHoldState::Remote);
                        }
                    }
                }
                Ok(states)
            })
        })
        .await
    }
}

fn strings(conn: &Connection, sql: &str, params: &[String]) -> Result<Vec<String>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_error)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, Option<String>>(0)
        })
        .map_err(sql_error)?;
    let mut values = Vec::new();
    for row in rows {
        if let Some(value) = row.map_err(sql_error)? {
            values.push(value);
        }
    }
    Ok(values)
}

struct RawEntry {
    seq: i64,
    op_id: String,
    hlc: String,
    entity: String,
    entity_id: String,
    kind: String,
    fields: Option<String>,
    size_bytes: i64,
}

fn entry(row: RawEntry) -> Result<OutboxEntry, DomainError> {
    let fields: Map<String, Value> = match row.fields.as_deref() {
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            Ok(Value::Null) => Map::new(),
            Ok(_) | Err(_) => return Err(internal_error("Stored sync op fields are not a JSON object")),
        },
        None => Map::new(),
    };
    let operation = SyncOperation {
        op_id: row.op_id,
        device_id: Hlc::parse(&row.hlc)?.device_id,
        hlc: row.hlc,
        entity: row
            .entity
            .parse::<SyncEntity>()
            .map_err(|err| internal_error(err.to_string()))?,
        entity_id: row.entity_id,
        kind: row
            .kind
            .parse::<SyncOpKind>()
            .map_err(|err| internal_error(err.to_string()))?,
        fields,
    };
    Ok(OutboxEntry {
        seq: row.seq,
        operation,
        size_bytes: row.size_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::*;
    use serde_json::json;
    use std::sync::Arc;

    fn local_op(entity: SyncEntity, entity_id: &str, hlc: &str, fields: Value) -> SyncOperation {
        SyncOperation {
            op_id: format!("op-{entity_id}-{hlc}"),
            hlc: hlc.to_owned(),
            device_id: Hlc::parse(hlc).unwrap().device_id,
            entity,
            entity_id: entity_id.to_owned(),
            kind: SyncOpKind::Upsert,
            fields: fields.as_object().unwrap().clone(),
        }
    }

    #[tokio::test]
    async fn explicit_ops_are_recorded_once_in_their_entity_space_and_paged_back() {
        let test = TestDb::new();
        set_capture(&test.db, "dev_local");
        test.write(|session| {
            add_asset(session, "asset_shared")?;
            session
                .update_where(
                    "assets",
                    &[("space_id", SqlValue::Text("spc_family".into()))],
                    "id = ?",
                    &[SqlValue::Text("asset_shared".into())],
                )
                .map(|_| ())
        });
        let outbox = SQLiteSyncOutbox::with_clock(test.db.clone(), PERSONAL_SPACE_ID, fixed_ms(1_000), fixed_now());
        let index = local_op(
            SyncEntity::AssetIndex,
            "asset_shared",
            "0000000000000900-000000-dev_local",
            json!({"ocr_text": "hola"}),
        );
        let device = local_op(
            SyncEntity::Device,
            "dev_local",
            "0000000000000901-000000-dev_local",
            json!({"name": "Laptop"}),
        );
        outbox.record(&index).await.unwrap();
        outbox.record(&index).await.unwrap();
        outbox.record(&device).await.unwrap();
        let pending = outbox.pending(256).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].operation, device);
        let family = SQLiteSyncOutbox::with_clock(test.db.clone(), "spc_family", fixed_ms(1_000), fixed_now());
        assert_eq!(family.pending(256).await.unwrap()[0].operation, index);
        let backlog = family.backlog(0).await.unwrap();
        assert_eq!(backlog.count, 1);
        family.remove(&[pending[0].seq]).await.unwrap(); // another space's seq: untouched
        assert_eq!(outbox.stats().await.unwrap().0, 1);
        family.clear().await.unwrap();
        assert_eq!(outbox.stats().await.unwrap().0, 1);
        assert!(family.pending(256).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn hlc_source_needs_an_attached_vault_and_is_monotonic() {
        let test = TestDb::new();
        let source = SQLiteHlcSource::with_clock(test.db.clone(), fixed_ms(5_000), fixed_now());
        assert_eq!(source.next().await.unwrap_err().code, VAULT_NOT_READY);
        set_capture(&test.db, "dev_local");
        let first = source.next().await.unwrap();
        source.observe("0000000000008000-000007-dev_peer").await.unwrap();
        let second = source.next().await.unwrap();
        assert!(first.starts_with("0000000000005000-000000"));
        assert!(second.as_str() > "0000000000008000-000007-dev_peer");
        assert!(source.observe("garbage").await.is_err());
    }

    #[tokio::test]
    async fn state_store_scopes_keys_and_batches_per_space() {
        let test = TestDb::new();
        let personal = SQLiteSyncStateStore::new(test.db.clone());
        let family = SQLiteSyncStateStore::for_space(test.db.clone(), "spc_family");
        family.set_value("last_applied_message_id", "9").await.unwrap();
        family.set_value("last_notice", "{}").await.unwrap();
        assert_eq!(personal.get_value("last_applied_message_id").await.unwrap(), None);
        assert_eq!(personal.get_value("last_notice").await.unwrap().as_deref(), Some("{}"));
        family.delete_value("last_applied_message_id").await.unwrap();
        assert_eq!(family.get_value("last_applied_message_id").await.unwrap(), None);
        test.exec(
            "INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at) \
             VALUES ('spc_family', 'b1', 1, '2026-01-01 12:00:00.000000')",
        );
        assert!(family.is_batch_applied("b1").await.unwrap());
        assert!(!personal.is_batch_applied("b1").await.unwrap());
        let _ = Arc::new(personal) as Arc<dyn SyncStateRepositoryPort>;
    }

    #[tokio::test]
    async fn hold_state_tells_missing_local_and_remote_assets_apart() {
        let test = TestDb::new();
        test.write(|session| {
            add_asset(session, "asset_local")?;
            add_asset(session, "asset_remote")?;
            add_blob(session, "blob_r", "asset_remote", "telegram", "original", 1)?;
            add_blob(session, "blob_l", "asset_local", "local", "original", 0)
        });
        let states = SQLiteHoldState::new(test.db.clone())
            .asset_states(&HashSet::from([
                "asset_local".to_owned(),
                "asset_remote".to_owned(),
                "gone".to_owned(),
            ]))
            .await
            .unwrap();
        assert_eq!(states["asset_local"], AssetHoldState::Local);
        assert_eq!(states["asset_remote"], AssetHoldState::Remote);
        assert_eq!(states["gone"], AssetHoldState::Missing);
    }
}

#[async_trait]
impl bento_ports::sync::SyncStateStorePort for SQLiteSyncStateStore {
    async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
        SQLiteSyncStateStore::delete_value(self, key).await
    }
}

#[async_trait]
impl bento_ports::sync::SyncOutboxStorePort for SQLiteSyncOutbox {
    async fn page(&self, after_seq: i64, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        SQLiteSyncOutbox::page(self, after_seq, limit).await
    }

    async fn backlog(&self, after_seq: i64) -> Result<OutboxBacklog, DomainError> {
        SQLiteSyncOutbox::backlog(self, after_seq).await
    }

    async fn clear(&self) -> Result<(), DomainError> {
        SQLiteSyncOutbox::clear(self).await
    }
}

#[async_trait]
impl bento_ports::sync::HoldStatePort for SQLiteHoldState {
    async fn asset_states(&self, asset_ids: &HashSet<String>) -> Result<HashMap<String, AssetHoldState>, DomainError> {
        SQLiteHoldState::asset_states(self, asset_ids).await
    }
}
