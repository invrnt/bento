//! Port of `bento/adapters/device_state.py`.
//!
//! Device policy settings and the run-now override, read from the catalog (shared by the API and worker).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rusqlite::OptionalExtension;
use serde_json::Value;

use bento_domain::device::DevicePolicy;
use bento_domain::settings_registry::platform_default;
use bento_domain::vault::isoformat;
use bento_ports::repositories::ClockPort;

use crate::db::models::{SyncStateModel, parse_datetime};
use crate::db::{Database, DbError, session_scope};

pub const RUN_NOW_KEY: &str = "backup.run_now_at";
pub const POLICY_KEYS: [&str; 4] = [
    "backup_wifi_only",
    "backup_videos_on_metered",
    "backup_only_charging",
    "ocr_requires_charging",
];
pub const CACHE_SECONDS: f64 = 2.0;

/// Monotonic seconds (Python `time.monotonic`).
pub type MonotonicClock = Arc<dyn Fn() -> f64 + Send + Sync>;

static MONOTONIC_START: Lazy<Instant> = Lazy::new(Instant::now);

fn monotonic() -> f64 {
    MONOTONIC_START.elapsed().as_secs_f64()
}

/// `DevicePolicy` from saved settings (LIVE apply), falling back to locked values and platform defaults.
///
/// `locked` holds values fixed by the host (environment in headless mode); they win over saved values.
/// Cached for [`CACHE_SECONDS`] because the worker asks before every claim.
pub struct SQLiteDevicePolicySource {
    database: Database,
    platform: String,
    locked: HashMap<String, Value>,
    clock: MonotonicClock,
    cached: Mutex<Option<(f64, DevicePolicy)>>,
}

impl SQLiteDevicePolicySource {
    pub fn new(database: Database, platform: String) -> Self {
        Self {
            database,
            platform,
            locked: HashMap::new(),
            clock: Arc::new(monotonic),
            cached: Mutex::new(None),
        }
    }

    /// Python keyword `locked=`.
    pub fn with_locked(mut self, locked: HashMap<String, Value>) -> Self {
        self.locked = locked;
        self
    }

    /// Python keyword `clock=`.
    pub fn with_clock(mut self, clock: MonotonicClock) -> Self {
        self.clock = clock;
        self
    }

    /// Python `__call__`. A catalog read error falls back to locked values and platform defaults (not cached):
    /// the worker asks again before the next claim.
    pub fn call(&self) -> DevicePolicy {
        match self.try_call() {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(error = %error, "Could not read the device policy settings; using defaults");
                self.policy_from(&HashMap::new())
            }
        }
    }

    /// [`Self::call`] that reports catalog errors.
    pub fn try_call(&self) -> Result<DevicePolicy, DbError> {
        if let Some((at, policy)) = self.cached.lock().as_ref() {
            if (self.clock)() - at < CACHE_SECONDS {
                return Ok(policy.clone());
            }
        }
        let saved = session_scope(&self.database, |session| {
            let marks = vec!["?"; POLICY_KEYS.len()].join(", ");
            let mut statement = session.prepare(&format!("SELECT key, value FROM settings WHERE key IN ({marks})"))?;
            let rows = statement.query_map(rusqlite::params_from_iter(POLICY_KEYS.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let saved = rows.collect::<rusqlite::Result<HashMap<String, String>>>()?;
            Ok(saved)
        })?;
        let policy = self.policy_from(&saved);
        *self.cached.lock() = Some(((self.clock)(), policy.clone()));
        Ok(policy)
    }

    fn policy_from(&self, saved: &HashMap<String, String>) -> DevicePolicy {
        DevicePolicy {
            wifi_only: self.value("backup_wifi_only", saved),
            videos_on_metered: self.value("backup_videos_on_metered", saved),
            only_charging: self.value("backup_only_charging", saved),
            ocr_requires_charging: self.value("ocr_requires_charging", saved),
        }
    }

    fn value(&self, key: &str, saved: &HashMap<String, String>) -> bool {
        let default = truthy(&platform_default(key, &self.platform).clone());
        if let Some(locked) = self.locked.get(key) {
            return as_bool(locked, default);
        }
        let Some(raw) = saved.get(key) else {
            return default;
        };
        match serde_json::from_str::<Value>(raw) {
            Ok(decoded) => as_bool(&decoded, default),
            Err(_) => as_bool(&Value::String(raw.clone()), default),
        }
    }
}

/// `POST /backup/run-now`: uploads queued up to that instant ignore the Wi-Fi rule.
pub struct SQLiteRunNowState {
    database: Database,
    clock: Arc<dyn ClockPort>,
}

impl SQLiteRunNowState {
    pub fn new(database: Database, clock: Arc<dyn ClockPort>) -> Self {
        Self { database, clock }
    }

    /// Python `__call__`: the override instant, or None (also when the catalog cannot be read).
    pub fn call(&self) -> Option<DateTime<Utc>> {
        let stored = self.database.with_conn(|conn| {
            Ok(conn
                .query_row("SELECT value FROM sync_state WHERE key = ?", [RUN_NOW_KEY], |row| {
                    row.get::<_, String>(0)
                })
                .optional()?)
        });
        match stored {
            Ok(Some(value)) if !value.is_empty() => parse_datetime(&value),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(error = %error, "Could not read the run-now override");
                None
            }
        }
    }

    pub fn request(&self) -> Result<DateTime<Utc>, DbError> {
        let now = self.clock.now();
        session_scope(&self.database, |session| {
            session.merge_model(&SyncStateModel {
                key: RUN_NOW_KEY.to_string(),
                value: isoformat(&now),
                updated_at: now,
            })
        })?;
        Ok(now)
    }
}

/// Python truthiness of a registry default.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn as_bool(value: &Value, default: bool) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::String(text) => match text.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            _ => default,
        },
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    struct FixedClock(DateTime<Utc>);

    impl ClockPort for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            self.0
        }
    }

    fn database() -> (tempfile::TempDir, Database) {
        let tmp = tempfile::tempdir().unwrap();
        let database = Database::open(tmp.path().join("bento.sqlite3")).unwrap();
        (tmp, database)
    }

    fn save(database: &Database, key: &str, value: &str) {
        database
            .with_conn(|conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO settings (key, value, updated_at) VALUES (?, ?, '2026-01-01 00:00:00.000000')",
                    [key, value],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn as_bool_matches_python() {
        assert!(as_bool(&json!(true), false));
        assert!(as_bool(&json!(" Yes "), false));
        assert!(!as_bool(&json!("0"), true));
        assert!(as_bool(&json!("maybe"), true));
        assert!(!as_bool(&json!(1), false)); // ints are not bools in `_as_bool`
    }

    #[test]
    fn saved_values_win_over_defaults_and_locked_values_win_over_saved() {
        let (_tmp, database) = database();
        save(&database, "backup_wifi_only", "false");
        save(&database, "backup_only_charging", "\"yes\"");
        save(&database, "ocr_requires_charging", "not json but true");
        let now = Arc::new(Mutex::new(0.0_f64));
        let clock_now = now.clone();
        let source = SQLiteDevicePolicySource::new(database.clone(), "android".to_string())
            .with_clock(Arc::new(move || *clock_now.lock()));
        let policy = source.call();
        assert!(!policy.wifi_only);
        assert!(policy.only_charging);
        // Unparseable JSON is read as the raw string, which is not a boolean word: the default stays.
        assert_eq!(
            policy.ocr_requires_charging,
            truthy(&platform_default("ocr_requires_charging", "android").clone())
        );

        save(&database, "backup_wifi_only", "true");
        assert!(!source.call().wifi_only, "cached for CACHE_SECONDS");
        *now.lock() = CACHE_SECONDS;
        assert!(source.call().wifi_only);

        let locked = SQLiteDevicePolicySource::new(database, "android".to_string())
            .with_locked(HashMap::from([("backup_wifi_only".to_string(), json!("no"))]));
        assert!(!locked.call().wifi_only);
    }

    #[test]
    fn run_now_round_trips_through_sync_state() {
        let (_tmp, database) = database();
        let at = Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap();
        let state = SQLiteRunNowState::new(database.clone(), Arc::new(FixedClock(at)));
        assert_eq!(state.call(), None);
        assert_eq!(state.request().unwrap(), at);
        assert_eq!(state.call(), Some(at));
        let stored: String = database
            .with_conn(|conn| {
                Ok(
                    conn.query_row("SELECT value FROM sync_state WHERE key = ?", [RUN_NOW_KEY], |row| {
                        row.get(0)
                    })?,
                )
            })
            .unwrap();
        assert_eq!(stored, "2026-03-04T05:06:07+00:00");
    }
}
