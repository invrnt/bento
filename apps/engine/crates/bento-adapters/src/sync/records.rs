//! Sync bookkeeping rows written inside a caller's transaction: HLC, outbox ops, field clocks, purge tombstones.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{
    Hlc, MAX_CLOCK_SKEW_MS, SyncEntity, SyncOpKind, SyncOperation, hlc_receive, hlc_tick, hlc_within,
};
use bento_domain::sync_state::{CAPTURE, LAST_HLC, is_space_scoped};
use bento_domain::vault::canonical_json;

use crate::db::engine::{Database, DbError};
use crate::db::models::{JsonDumpStyle, dump_json};

use super::mapping::to_db_datetime;

const LOGGER: &str = "bento.sync.records";

/// Wall clock in Unix milliseconds (injectable for tests).
pub type NowMs = Arc<dyn Fn() -> i64 + Send + Sync>;
/// Wall clock as a UTC timestamp (injectable for tests).
pub type Now = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

pub fn system_now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn system_now() -> DateTime<Utc> {
    Utc::now()
}

/// `NowMs` of the system clock.
pub fn system_now_ms_fn() -> NowMs {
    Arc::new(system_now_ms)
}

/// `Now` of the system clock.
pub fn system_now_fn() -> Now {
    Arc::new(system_now)
}

// Errors and transaction helpers shared by the sync adapters

fn error(code: &str, message: impl Into<String>) -> DomainError {
    DomainError::simple(code, message)
}

/// A SQLite failure as a domain error (never carries row values).
pub(crate) fn sql_error(err: rusqlite::Error) -> DomainError {
    error("internal_error", format!("Database error: {err}"))
}

pub(crate) fn validation_failed(message: impl Into<String>) -> DomainError {
    DomainError::validation_failed(message, None)
}

pub(crate) fn internal_error(message: impl Into<String>) -> DomainError {
    error("internal_error", message)
}

/// `session_scope`: run `f` in one committed transaction of `db` (raw SQL: never captured).
pub(crate) fn session_scope<T>(
    db: &Database,
    f: impl FnOnce(&Connection) -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    db.transaction(|session| f(session.conn()).map_err(DbError::from))
        .map_err(DomainError::from)
}

/// Run blocking database work off the async runtime.
pub(crate) async fn run_blocking<T, F>(db: &Database, f: F) -> Result<T, DomainError>
where
    T: Send + 'static,
    F: FnOnce(&Database) -> Result<T, DomainError> + Send + 'static,
{
    let db = db.clone();
    tokio::task::spawn_blocking(move || f(&db))
        .await
        .map_err(|err| internal_error(format!("Sync database task failed: {err}")))?
}

// Capture config

/// `sync_state["capture"]`: the vault and device this database captures changes for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureConfig {
    pub vault_id: String,
    pub device_id: String,
}

impl CaptureConfig {
    pub fn parse(raw: Option<&str>) -> Option<CaptureConfig> {
        let raw = raw.filter(|value| !value.is_empty())?;
        let data: Value = serde_json::from_str(raw).ok()?;
        let object = data.as_object()?;
        let vault_id = object.get("vault_id")?.as_str()?;
        let device_id = object.get("device_id")?.as_str()?;
        if !device_id.starts_with("dev_") {
            return None;
        }
        Some(CaptureConfig {
            vault_id: vault_id.to_owned(),
            device_id: device_id.to_owned(),
        })
    }
}

pub fn load_capture_config(conn: &Connection) -> Result<Option<CaptureConfig>, DomainError> {
    let row = conn
        .query_row("SELECT value FROM sync_state WHERE key = ?", [CAPTURE], |row| {
            row.get::<_, String>(0)
        })
        .optional();
    match row {
        Ok(value) => Ok(CaptureConfig::parse(value.as_deref())),
        // Databases older than migration 0004 have no sync tables: nothing to capture.
        Err(err) if err.to_string().contains("no such table") => Ok(None),
        Err(err) => Err(sql_error(err)),
    }
}

/// Take the database write lock now, before reading rows this transaction rewrites from what it read.
///
/// The API and the worker may run on one SQLite file, and a deferred transaction only takes the write lock at its
/// first INSERT/UPDATE/DELETE, so plain reads see whatever another writer commits meanwhile. Sync bookkeeping is
/// read-modify-write (`last_hlc`, field clocks, other `sync_state` keys): this no-op UPDATE starts the write and
/// holds the lock until commit; the other writer waits its busy timeout.
pub fn begin_write(conn: &Connection) -> Result<(), DomainError> {
    conn.execute("UPDATE sync_state SET key = key WHERE 0 = 1", [])
        .map(|_| ())
        .map_err(sql_error)
}

// Sync state rows

/// Whether `key` of `space_id` lives in `space_sync_state`: the space-scoped keys, and `capture` of a shared space
/// (its own attach marker; the personal space's stays device-wide in `sync_state`).
fn stored_per_space(key: &str, space_id: &str) -> bool {
    is_space_scoped(key) || (key == CAPTURE && space_id != PERSONAL_SPACE_ID)
}

/// Shared spaces whose changes this device captures: those with an attach marker (`capture`) in `space_sync_state`.
pub fn captured_shared_spaces(conn: &Connection) -> Result<HashSet<String>, DomainError> {
    let mut statement = conn
        .prepare("SELECT space_id FROM space_sync_state WHERE key = ? AND space_id != ? AND value != ''")
        .map_err(sql_error)?;
    let rows = statement
        .query_map([CAPTURE, PERSONAL_SPACE_ID], |row| row.get::<_, String>(0))
        .map_err(sql_error)?;
    rows.collect::<Result<HashSet<String>, _>>().map_err(sql_error)
}

/// The value of `key`: `space_sync_state` of `space_id` for space-scoped keys, else `sync_state`.
pub fn get_state(conn: &Connection, key: &str, space_id: &str) -> Result<Option<String>, DomainError> {
    let result = if stored_per_space(key, space_id) {
        conn.query_row(
            "SELECT value FROM space_sync_state WHERE space_id = ? AND key = ?",
            [space_id, key],
            |row| row.get::<_, String>(0),
        )
    } else {
        conn.query_row("SELECT value FROM sync_state WHERE key = ?", [key], |row| {
            row.get::<_, String>(0)
        })
    };
    result.optional().map_err(sql_error)
}

pub fn put_state(
    conn: &Connection,
    key: &str,
    value: &str,
    now: &DateTime<Utc>,
    space_id: &str,
) -> Result<(), DomainError> {
    begin_write(conn)?;
    let at = to_db_datetime(now);
    if stored_per_space(key, space_id) {
        conn.execute(
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            [space_id, key, value, at.as_str()],
        )
    } else {
        conn.execute(
            "INSERT INTO sync_state (key, value, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            [key, value, at.as_str()],
        )
    }
    .map(|_| ())
    .map_err(sql_error)
}

pub fn delete_state(conn: &Connection, key: &str, space_id: &str) -> Result<(), DomainError> {
    if stored_per_space(key, space_id) {
        conn.execute(
            "DELETE FROM space_sync_state WHERE space_id = ? AND key = ?",
            [space_id, key],
        )
    } else {
        conn.execute("DELETE FROM sync_state WHERE key = ?", [key])
    }
    .map(|_| ())
    .map_err(sql_error)
}

/// Space of an asset (and of its child rows); the personal space when the asset is unknown here.
pub fn asset_space(conn: &Connection, asset_id: Option<&str>) -> Result<String, DomainError> {
    let Some(asset_id) = asset_id.filter(|value| !value.is_empty()) else {
        return Ok(PERSONAL_SPACE_ID.to_owned());
    };
    let space: Option<Option<String>> = conn
        .query_row("SELECT space_id FROM assets WHERE id = ?", [asset_id], |row| row.get(0))
        .optional()
        .map_err(sql_error)?;
    Ok(space
        .flatten()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| PERSONAL_SPACE_ID.to_owned()))
}

/// Size of an op as published: its canonical JSON.
pub fn op_size(operation: &SyncOperation) -> i64 {
    canonical_json(&Value::from(operation.to_dict())).len() as i64
}

/// A stored field clock or device HLC is usable: well formed and not beyond the local clock plus skew.
///
/// Anything else (written before remote clocks were bounded, or corrupted) is ignored and overwritten, so a
/// poisoned clock can never freeze an entity or make local ticks fail.
pub fn trusted_clock(value: &str, now_ms: i64) -> bool {
    hlc_within(value, now_ms + MAX_CLOCK_SKEW_MS)
}

fn parse_hlc(value: &str) -> Option<Hlc> {
    Hlc::parse(value).ok()
}

/// The device HLC inside one transaction: loaded once, ticked per op, stored back on every change.
///
/// A stored HLC that is malformed or ahead of the wall clock by more than the allowed skew is clamped to the
/// wall clock (and repaired on the next store).
pub struct HlcCursor<'c> {
    conn: &'c Connection,
    device_id: String,
    now_ms: NowMs,
    now: Now,
    last: Option<Hlc>,
}

impl<'c> HlcCursor<'c> {
    pub fn new(conn: &'c Connection, device_id: &str, now_ms: NowMs, now: Now) -> Self {
        Self {
            conn,
            device_id: device_id.to_owned(),
            now_ms,
            now,
            last: None,
        }
    }

    pub fn current(&mut self, now_ms: Option<i64>) -> Result<Hlc, DomainError> {
        if let Some(last) = &self.last {
            return Ok(last.clone());
        }
        begin_write(self.conn)?;
        let stored_value: Option<String> = self
            .conn
            .query_row("SELECT value FROM sync_state WHERE key = ?", [LAST_HLC], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sql_error)?;
        let mut stored = stored_value.as_deref().and_then(parse_hlc);
        let mut now_ms = now_ms;
        if stored_value.is_some() && stored.is_some() && now_ms.is_none() {
            now_ms = Some((self.now_ms)());
        }
        if let Some(value) = &stored_value {
            if stored.is_none() || !trusted_clock(value, now_ms.unwrap_or(0)) {
                tracing::warn!(target: LOGGER, "Integrity: reset an untrusted device HLC to the wall clock");
                stored = None;
            }
        }
        let (physical_ms, counter) = stored.map(|hlc| (hlc.physical_ms, hlc.counter)).unwrap_or((0, 0));
        let last = Hlc {
            physical_ms,
            counter,
            device_id: self.device_id.clone(),
        };
        self.last = Some(last.clone());
        Ok(last)
    }

    /// Next local HLC, strictly greater than the stored one and than `after` (an existing, trusted field clock).
    pub fn tick(&mut self, after: &str) -> Result<String, DomainError> {
        let now_ms = (self.now_ms)();
        let current = self.current(Some(now_ms))?;
        let mut candidate = hlc_tick(&current, now_ms);
        let floor = if !after.is_empty() && trusted_clock(after, now_ms) {
            parse_hlc(after)
        } else {
            None
        };
        if let Some(floor) = floor {
            if candidate.format().as_str() <= after {
                candidate = hlc_receive(&candidate, &floor, now_ms);
            }
        }
        self.store(candidate)
    }

    pub fn observe(&mut self, remote: &str) -> Result<String, DomainError> {
        let parsed = parse_hlc(remote);
        let now_ms = (self.now_ms)();
        let current = self.current(Some(now_ms))?;
        match parsed {
            Some(parsed) if trusted_clock(remote, now_ms) => {
                let received = hlc_receive(&current, &parsed, now_ms);
                self.store(received)
            }
            _ => Ok(current.format()),
        }
    }

    fn store(&mut self, value: Hlc) -> Result<String, DomainError> {
        let formatted = value.format();
        self.last = Some(value);
        put_state(self.conn, LAST_HLC, &formatted, &(self.now)(), PERSONAL_SPACE_ID)?;
        Ok(formatted)
    }
}

type ClockKey = (String, String, String);

/// Adds outbox rows and local field clocks/tombstones for local ops, in the caller's transaction.
///
/// Every op belongs to one space (`space_id`): its outbox row, field clocks and purge tombstone are that space's.
pub struct OpWriter<'c> {
    conn: &'c Connection,
    config: CaptureConfig,
    now_ms: NowMs,
    now: Now,
    pub hlc: HlcCursor<'c>,
    clocks: HashMap<ClockKey, BTreeMap<String, String>>,
    purged: HashSet<ClockKey>,
    pub count: i64,
}

impl<'c> OpWriter<'c> {
    pub fn new(conn: &'c Connection, config: CaptureConfig, now_ms: NowMs, now: Now) -> Self {
        let hlc = HlcCursor::new(conn, &config.device_id, now_ms.clone(), now.clone());
        Self {
            conn,
            config,
            now_ms,
            now,
            hlc,
            clocks: HashMap::new(),
            purged: HashSet::new(),
            count: 0,
        }
    }

    /// `OpWriter` with the system clock.
    pub fn with_system_clock(conn: &'c Connection, config: CaptureConfig) -> Self {
        Self::new(conn, config, system_now_ms_fn(), system_now_fn())
    }

    pub fn emit(
        &mut self,
        entity: SyncEntity,
        entity_id: &str,
        kind: SyncOpKind,
        fields: Map<String, Value>,
        space_id: &str,
    ) -> Result<SyncOperation, DomainError> {
        if entity_id.trim().is_empty() {
            return Err(validation_failed("Sync operation entity id is required"));
        }
        let now_ms = (self.now_ms)();
        let newest = self
            .clock_rows(space_id, &entity, entity_id)?
            .values()
            .filter(|hlc| trusted_clock(hlc, now_ms))
            .max()
            .cloned()
            .unwrap_or_default();
        let operation = SyncOperation {
            op_id: uuid::Uuid::new_v4().to_string(),
            hlc: self.hlc.tick(&newest)?,
            device_id: self.config.device_id.clone(),
            entity,
            entity_id: entity_id.to_owned(),
            kind,
            fields,
        };
        self.write(&operation, space_id)?;
        Ok(operation)
    }

    pub fn write(&mut self, operation: &SyncOperation, space_id: &str) -> Result<(), DomainError> {
        let now = to_db_datetime(&(self.now)());
        // The catalog's JSON column format (`", "`/`": "` separators, ASCII escapes).
        let fields_json = dump_json(&Value::Object(operation.fields.clone()), JsonDumpStyle::DEFAULT);
        let entity = operation.entity.as_str();
        self.conn
            .execute(
                "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at, space_id) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                rusqlite::params![
                    operation.op_id,
                    operation.hlc,
                    entity,
                    operation.entity_id,
                    operation.kind.as_str(),
                    fields_json,
                    op_size(operation),
                    now,
                    space_id,
                ],
            )
            .map_err(sql_error)?;
        let now_ms = (self.now_ms)();
        self.clock_rows(space_id, &operation.entity, &operation.entity_id)?;
        let key: ClockKey = (space_id.to_owned(), entity.to_owned(), operation.entity_id.clone());
        if operation.kind == SyncOpKind::Upsert {
            for name in operation.fields.keys() {
                let current = self.clocks.get(&key).and_then(|clocks| clocks.get(name)).cloned();
                match current {
                    None => {
                        self.conn
                            .execute(
                                "INSERT INTO sync_field_clocks (space_id, entity, entity_id, field, hlc) \
                                 VALUES (?, ?, ?, ?, ?)",
                                [
                                    space_id,
                                    entity,
                                    operation.entity_id.as_str(),
                                    name.as_str(),
                                    operation.hlc.as_str(),
                                ],
                            )
                            .map_err(sql_error)?;
                    }
                    Some(stored) if stored < operation.hlc || !trusted_clock(&stored, now_ms) => {
                        self.conn
                            .execute(
                                "UPDATE sync_field_clocks SET hlc = ? \
                                 WHERE space_id = ? AND entity = ? AND entity_id = ? AND field = ?",
                                [
                                    operation.hlc.as_str(),
                                    space_id,
                                    entity,
                                    operation.entity_id.as_str(),
                                    name.as_str(),
                                ],
                            )
                            .map_err(sql_error)?;
                    }
                    Some(_) => continue,
                }
                if let Some(clocks) = self.clocks.get_mut(&key) {
                    clocks.insert(name.clone(), operation.hlc.clone());
                }
            }
        } else {
            self.conn
                .execute(
                    "DELETE FROM sync_field_clocks WHERE space_id = ? AND entity = ? AND entity_id = ?",
                    [space_id, entity, operation.entity_id.as_str()],
                )
                .map_err(sql_error)?;
            if let Some(clocks) = self.clocks.get_mut(&key) {
                clocks.clear();
            }
            // A dated folder of a shared space may have come back since an earlier purge: the last one counts.
            let comes_back = operation.entity == SyncEntity::Folder && space_id != PERSONAL_SPACE_ID;
            if self.purged.insert(key) || comes_back {
                let keep = if comes_back {
                    "DO UPDATE SET hlc = excluded.hlc, purged_at = excluded.purged_at WHERE excluded.hlc > hlc"
                } else {
                    "DO NOTHING"
                };
                self.conn
                    .execute(
                        &format!(
                            "INSERT INTO sync_purged (space_id, entity, entity_id, hlc, purged_at) \
                             VALUES (?, ?, ?, ?, ?) ON CONFLICT (space_id, entity, entity_id) {keep}"
                        ),
                        [
                            space_id,
                            entity,
                            operation.entity_id.as_str(),
                            operation.hlc.as_str(),
                            now.as_str(),
                        ],
                    )
                    .map_err(sql_error)?;
            }
        }
        self.count += 1;
        Ok(())
    }

    fn clock_rows(
        &mut self,
        space_id: &str,
        entity: &SyncEntity,
        entity_id: &str,
    ) -> Result<&BTreeMap<String, String>, DomainError> {
        let key: ClockKey = (space_id.to_owned(), entity.as_str().to_owned(), entity_id.to_owned());
        if !self.clocks.contains_key(&key) {
            if self.clocks.is_empty() {
                begin_write(self.conn)?;
            }
            let loaded = load_field_clocks(self.conn, space_id, entity.as_str(), entity_id)?;
            self.clocks.insert(key.clone(), loaded);
        }
        Ok(&self.clocks[&key])
    }
}

/// Field → clock of one entity in one space.
pub fn load_field_clocks(
    conn: &Connection,
    space_id: &str,
    entity: &str,
    entity_id: &str,
) -> Result<BTreeMap<String, String>, DomainError> {
    let mut statement = conn
        .prepare("SELECT field, hlc FROM sync_field_clocks WHERE space_id = ? AND entity = ? AND entity_id = ?")
        .map_err(sql_error)?;
    let rows = statement
        .query_map([space_id, entity, entity_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sql_error)?;
    let mut clocks = BTreeMap::new();
    for row in rows {
        let (field, hlc) = row.map_err(sql_error)?;
        clocks.insert(field, hlc);
    }
    Ok(clocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::{NOW, memory_db};
    use std::sync::Mutex;

    #[test]
    fn capture_config_needs_a_vault_and_a_dev_device() {
        assert_eq!(
            CaptureConfig::parse(Some(r#"{"vault_id": "v", "device_id": "dev_a"}"#)),
            Some(CaptureConfig {
                vault_id: "v".into(),
                device_id: "dev_a".into()
            })
        );
        assert_eq!(
            CaptureConfig::parse(Some(r#"{"vault_id": "v", "device_id": "x"}"#)),
            None
        );
        assert_eq!(
            CaptureConfig::parse(Some(r#"{"vault_id": 1, "device_id": "dev_a"}"#)),
            None
        );
        assert_eq!(CaptureConfig::parse(Some("not json")), None);
        assert_eq!(CaptureConfig::parse(None), None);
    }

    #[test]
    fn device_hlc_is_monotonic_across_restarts_and_clock_regressions() {
        let conn = memory_db();
        let times = Arc::new(Mutex::new(vec![5_000_i64, 5_000, 4_000, 3_000, 9_000].into_iter()));
        let clock = {
            let times = times.clone();
            Arc::new(move || times.lock().unwrap().next().unwrap_or(9_000)) as NowMs
        };
        let now: Now = Arc::new(|| *NOW);
        let mut issued = Vec::new();
        for _ in 0..3 {
            let mut cursor = HlcCursor::new(&conn, "dev_local", clock.clone(), now.clone());
            issued.push(cursor.tick("").unwrap());
        }
        let remote = "0000000000008000-000007-dev_peer";
        let mut cursor = HlcCursor::new(&conn, "dev_local", clock.clone(), now.clone());
        cursor.observe(remote).unwrap();
        let mut cursor = HlcCursor::new(&conn, "dev_local", clock, now);
        issued.push(cursor.tick("").unwrap());
        let mut sorted = issued.clone();
        sorted.sort();
        assert_eq!(issued, sorted);
        assert_eq!(issued.iter().collect::<HashSet<_>>().len(), issued.len());
        assert!(issued.last().unwrap().as_str() > remote);
        assert!(issued[0].starts_with("0000000000005000-000000"));
    }

    #[test]
    fn untrusted_stored_hlcs_are_reset_to_the_wall_clock() {
        let conn = memory_db();
        put_state(
            &conn,
            LAST_HLC,
            "9999999999999999-000000-dev_local",
            &NOW,
            PERSONAL_SPACE_ID,
        )
        .unwrap();
        let mut cursor = HlcCursor::new(&conn, "dev_local", Arc::new(|| 1_000), Arc::new(|| *NOW));
        assert_eq!(cursor.tick("").unwrap(), "0000000000001000-000000-dev_local");
    }

    #[test]
    fn space_scoped_state_keys_live_per_space() {
        let conn = memory_db();
        put_state(&conn, "last_applied_message_id", "5", &NOW, "space_a").unwrap();
        put_state(&conn, "last_hlc_other", "x", &NOW, "space_a").unwrap();
        assert_eq!(
            get_state(&conn, "last_applied_message_id", "space_a")
                .unwrap()
                .as_deref(),
            Some("5")
        );
        assert_eq!(
            get_state(&conn, "last_applied_message_id", PERSONAL_SPACE_ID).unwrap(),
            None
        );
        assert_eq!(
            get_state(&conn, "last_hlc_other", PERSONAL_SPACE_ID)
                .unwrap()
                .as_deref(),
            Some("x")
        );
        delete_state(&conn, "last_applied_message_id", "space_a").unwrap();
        assert_eq!(get_state(&conn, "last_applied_message_id", "space_a").unwrap(), None);
    }

    #[test]
    fn the_last_purge_of_a_folder_of_a_shared_space_counts() {
        let conn = memory_db();
        let config = CaptureConfig {
            vault_id: "v".into(),
            device_id: "dev_local".into(),
        };
        let now: Now = Arc::new(|| *NOW);
        let mut writer = OpWriter::new(&conn, config, Arc::new(|| 1_000), now);
        for space in ["spc_a", PERSONAL_SPACE_ID] {
            for ms in [10, 30, 20] {
                let purge = SyncOperation {
                    op_id: format!("op-{space}-{ms}"),
                    hlc: format!("{ms:016}-000000-dev_local"),
                    device_id: "dev_local".into(),
                    entity: SyncEntity::Folder,
                    entity_id: "folder_1".into(),
                    kind: SyncOpKind::Purge,
                    fields: Map::new(),
                };
                writer.write(&purge, space).unwrap();
            }
        }
        for (space, ms) in [("spc_a", 30), (PERSONAL_SPACE_ID, 10)] {
            let stored: String = conn
                .query_row("SELECT hlc FROM sync_purged WHERE space_id = ?", [space], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(stored, format!("{ms:016}-000000-dev_local"), "{space}");
        }
    }
}
