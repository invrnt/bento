//! Port of `bento/adapters/runtime/power_state.py`.
//!
//! The desktop's power state, as the worker sees it (`BENTO_POWER_STATE_FILE`).
//!
//! The Electron host writes `<data_dir>/run/power.json` as `{on_battery, battery_percent, low_battery, updated_at}`
//! from `powerMonitor` (rewritten about every minute while on battery). Indexing pauses while `low_battery` is
//! true. A missing, unreadable or stale file (older than `STALE_AFTER_SECONDS`) means "on AC": a desktop that
//! stopped writing it must never keep the library unindexed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde_json::Value;

pub const POWER_STATE_FILE_ENV: &str = "BENTO_POWER_STATE_FILE";
pub const STALE_AFTER_SECONDS: f64 = 5.0 * 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PowerState {
    pub on_battery: bool,
    pub battery_percent: Option<i64>,
    pub low_battery: bool,
}

pub const ON_AC: PowerState = PowerState {
    on_battery: false,
    battery_percent: None,
    low_battery: false,
};

/// Wall clock in seconds since the epoch (test seam).
pub type WallClock = Arc<dyn Fn() -> f64 + Send + Sync>;

#[derive(Default)]
struct Cache {
    stamp: Option<(i128, u64)>,
    cached: Option<(PowerState, f64)>,
}

/// Reads the file at most once per change (mtime/size); staleness is re-checked on every call.
pub struct PowerStateFile {
    path: PathBuf,
    now: WallClock,
    cache: Mutex<Cache>,
}

impl PowerStateFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_clock(path, Arc::new(wall_time))
    }

    pub fn with_clock(path: impl Into<PathBuf>, now: WallClock) -> Self {
        Self {
            path: path.into(),
            now,
            cache: Mutex::new(Cache::default()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn current(&self) -> PowerState {
        let mut cache = self.cache.lock();
        let Ok(metadata) = std::fs::metadata(&self.path) else {
            *cache = Cache::default();
            return ON_AC;
        };
        let mtime = mtime_seconds(&metadata);
        let stamp = (mtime_ns(&metadata), metadata.len());
        if cache.stamp != Some(stamp) {
            cache.stamp = Some(stamp);
            cache.cached = read(&self.path, mtime);
        }
        let Some((state, written_at)) = cache.cached else {
            return ON_AC;
        };
        if (self.now)() - written_at > STALE_AFTER_SECONDS {
            return ON_AC;
        }
        state
    }

    pub fn low_battery(&self) -> bool {
        self.current().low_battery
    }
}

/// `None` when no host writes a power state (headless, Docker, CLI daemon).
pub fn power_state_from_environment(environ: Option<&HashMap<String, String>>) -> Option<PowerStateFile> {
    let raw = match environ {
        Some(map) => map.get(POWER_STATE_FILE_ENV).cloned(),
        None => std::env::var(POWER_STATE_FILE_ENV).ok(),
    }
    .unwrap_or_default();
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let path = expand_user(raw);
    if path.is_absolute() {
        Some(PowerStateFile::new(path))
    } else {
        None
    }
}

fn expand_user(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~")
        && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    PathBuf::from(raw)
}

fn wall_time() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn mtime_ns(metadata: &std::fs::Metadata) -> i128 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

fn mtime_seconds(metadata: &std::fs::Metadata) -> f64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn read(path: &Path, fallback_time: f64) -> Option<(PowerState, f64)> {
    let text = std::fs::read_to_string(path).ok()?;
    let Value::Object(payload) = serde_json::from_str::<Value>(&text).ok()? else {
        return None;
    };
    let on_battery = payload.get("on_battery") == Some(&Value::Bool(true));
    let battery_percent = match payload.get("battery_percent") {
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|p| (0.0..=100.0).contains(p))
            .map(|p| p.trunc() as i64),
        _ => None,
    };
    let state = PowerState {
        on_battery,
        battery_percent,
        low_battery: on_battery && payload.get("low_battery") == Some(&Value::Bool(true)),
    };
    Some((state, timestamp(payload.get("updated_at"), fallback_time)))
}

/// An aware ISO timestamp; a naive or unparsable one falls back to the file time.
fn timestamp(value: Option<&Value>, fallback: f64) -> f64 {
    let Some(Value::String(text)) = value else {
        return fallback;
    };
    if text.is_empty() {
        return fallback;
    }
    match chrono::DateTime::parse_from_rfc3339(text) {
        Ok(parsed) => parsed.timestamp_micros() as f64 / 1_000_000.0,
        Err(_) => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};
    use serde_json::json;

    fn now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).single().expect("time")
    }

    fn write_power(path: &Path, low: bool, on_battery: bool, updated_at: Option<chrono::DateTime<Utc>>, percent: i64) {
        let mut document = json!({"on_battery": on_battery, "battery_percent": percent, "low_battery": low});
        if let Some(at) = updated_at {
            document["updated_at"] = Value::String(at.to_rfc3339().replace("+00:00", "Z"));
        }
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, document.to_string()).expect("write");
    }

    fn reader(path: &Path, at: chrono::DateTime<Utc>) -> PowerStateFile {
        let seconds = at.timestamp() as f64;
        PowerStateFile::with_clock(path, Arc::new(move || seconds))
    }

    #[test]
    fn missing_broken_and_stale_files_mean_on_ac() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("run").join("power.json");
        assert!(!reader(&path, now()).low_battery());

        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, "{not json").expect("write");
        assert!(!reader(&path, now()).low_battery());

        write_power(&path, true, true, Some(now()), 12);
        assert!(reader(&path, now()).low_battery());
        assert_eq!(reader(&path, now()).current().battery_percent, Some(12));
        let stale = STALE_AFTER_SECONDS as i64;
        assert!(reader(&path, now() + Duration::seconds(stale - 1)).low_battery());
        assert!(!reader(&path, now() + Duration::seconds(stale + 1)).low_battery());

        write_power(&path, true, false, Some(now()), 12); // low only counts on battery
        assert!(!reader(&path, now()).low_battery());
    }

    #[test]
    fn the_file_time_stands_in_for_a_missing_updated_at() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("power.json");
        write_power(&path, true, true, None, 12);
        let written = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(now().timestamp() as u64);
        let handle = std::fs::File::options().write(true).open(&path).expect("open");
        handle.set_modified(written).expect("utime");
        assert!(reader(&path, now()).low_battery());
        assert!(!reader(&path, now() + Duration::minutes(6)).low_battery());
    }

    #[test]
    fn a_rewritten_file_is_read_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("power.json");
        let power = reader(&path, now());
        write_power(&path, true, true, Some(now()), 12);
        assert!(power.low_battery());

        write_power(&path, false, true, Some(now()), 80);
        let later = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(now().timestamp() as u64 + 60);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(later)
            .expect("utime");
        assert!(!power.low_battery());
    }

    #[test]
    fn power_file_comes_from_the_environment() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(power_state_from_environment(Some(&HashMap::new())).is_none());
        let relative = HashMap::from([(POWER_STATE_FILE_ENV.to_string(), "relative/power.json".to_string())]);
        assert!(power_state_from_environment(Some(&relative)).is_none());
        let target = dir.path().join("power.json");
        let absolute = HashMap::from([(POWER_STATE_FILE_ENV.to_string(), target.display().to_string())]);
        let found = power_state_from_environment(Some(&absolute)).expect("found");
        assert_eq!(found.path(), target.as_path());
    }
}
