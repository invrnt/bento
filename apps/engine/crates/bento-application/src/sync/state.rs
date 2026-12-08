//! Port of `bento/application/sync/state.py`.
//!
//! `sync_state` keys owned by the sync engine and typed accessors over the key/value store.
//!
//! Values are text: integers in decimal, timestamps in ISO-8601 UTC, structured values as compact JSON.

use std::sync::Arc;

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Timelike, Utc};
use serde_json::Value;

use bento_domain::errors::DomainError;
use bento_domain::vault::canonical_json;
use bento_ports::sync::SyncStateRepositoryPort;

use crate::sync::ports::SyncStateStorePort;

/// Typed helpers over `SyncStateStorePort`.
#[derive(Clone)]
pub struct SyncStateValues {
    pub store: Arc<dyn SyncStateStorePort>,
}

impl SyncStateValues {
    pub fn new(store: Arc<dyn SyncStateStorePort>) -> Self {
        Self { store }
    }

    /// The stored JSON value, or `None` when the key is absent or not valid JSON.
    pub async fn get_json(&self, key: &str) -> Result<Option<Value>, DomainError> {
        let Some(raw) = self.store.get_value(key).await? else {
            return Ok(None);
        };
        Ok(serde_json::from_str(&raw).ok())
    }

    /// Compact JSON with sorted keys and non-ASCII kept as is (Python `json.dumps(sort_keys=True, ...)`).
    pub async fn set_json(&self, key: &str, value: &Value) -> Result<(), DomainError> {
        self.store.set_value(key, &compact_json(value)).await
    }

    pub async fn get_int(&self, key: &str, default: i64) -> Result<i64, DomainError> {
        let raw = self.store.get_value(key).await?;
        Ok(raw.and_then(|raw| parse_python_int(&raw)).unwrap_or(default))
    }

    pub async fn set_int(&self, key: &str, value: i64) -> Result<(), DomainError> {
        self.store.set_value(key, &value.to_string()).await
    }

    pub async fn get_datetime(&self, key: &str) -> Result<Option<DateTime<Utc>>, DomainError> {
        Ok(parse_timestamp(self.store.get_value(key).await?.as_deref()))
    }

    pub async fn set_datetime(&self, key: &str, value: DateTime<Utc>) -> Result<(), DomainError> {
        self.store.set_value(key, &format_timestamp(value)).await
    }

    pub async fn delete(&self, key: &str) -> Result<(), DomainError> {
        self.store.delete_value(key).await
    }
}

/// Canonical compact JSON text (sorted keys, no spaces, UTF-8 kept).
pub fn compact_json(value: &Value) -> String {
    String::from_utf8(canonical_json(value)).unwrap_or_else(|_| value.to_string())
}

/// Python `int(text)` for the decimal values this module writes: surrounding whitespace, an optional sign and
/// `_` digit separators are accepted.
pub fn parse_python_int(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with('_') || trimmed.ends_with('_') || trimmed.contains("__") {
        return None;
    }
    trimmed.replace('_', "").parse::<i64>().ok()
}

/// Python `datetime.isoformat()` of a UTC timestamp: `YYYY-MM-DDTHH:MM:SS[.ffffff]+00:00`.
pub fn format_timestamp(value: DateTime<Utc>) -> String {
    let micros = value.nanosecond() % 1_000_000_000 / 1_000;
    let base = value.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

/// Python `datetime.fromisoformat` (naive values are UTC); `None` for empty or malformed text.
pub fn parse_timestamp(value: Option<&str>) -> Option<DateTime<Utc>> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Some(parsed.with_timezone(&Utc));
    }
    // `fromisoformat` also accepts a space separator and offsets without a colon.
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%.f%z",
    ] {
        if let Ok(parsed) = DateTime::parse_from_str(text, format) {
            return Some(parsed.with_timezone(&Utc));
        }
    }
    let naive = text.strip_suffix('Z').unwrap_or(text);
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(naive, format) {
            return Some(parsed.and_utc());
        }
    }
    NaiveDate::parse_from_str(naive, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|at| at.and_utc())
}

/// RFC 3339 with `+00:00` and microseconds when present; kept for callers that need chrono's own format.
pub fn rfc3339(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::AutoSi, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn timestamps_round_trip_like_python_isoformat() {
        let at = Utc.with_ymd_and_hms(2026, 5, 1, 9, 0, 0).unwrap();
        assert_eq!(format_timestamp(at), "2026-05-01T09:00:00+00:00");
        let fine = at + chrono::Duration::microseconds(1_500);
        assert_eq!(format_timestamp(fine), "2026-05-01T09:00:00.001500+00:00");
        assert_eq!(parse_timestamp(Some("2026-05-01T09:00:00+00:00")), Some(at));
        assert_eq!(parse_timestamp(Some("2026-05-01T09:00:00.001500+00:00")), Some(fine));
        assert_eq!(parse_timestamp(Some("2026-05-01T09:00:00")), Some(at));
        assert_eq!(parse_timestamp(Some("2026-05-01T11:00:00+02:00")), Some(at));
        assert_eq!(parse_timestamp(Some("")), None);
        assert_eq!(parse_timestamp(Some("soon")), None);
        assert_eq!(parse_timestamp(None), None);
    }

    #[test]
    fn ints_parse_like_python() {
        assert_eq!(parse_python_int(" 42 "), Some(42));
        assert_eq!(parse_python_int("-3"), Some(-3));
        assert_eq!(parse_python_int("1_000"), Some(1000));
        assert_eq!(parse_python_int("4.0"), None);
        assert_eq!(parse_python_int(""), None);
    }

    #[test]
    fn json_is_compact_and_sorted() {
        let value = serde_json::json!({"b": 1, "a": {"d": "ñ", "c": null}});
        assert_eq!(compact_json(&value), r#"{"a":{"c":null,"d":"ñ"},"b":1}"#);
    }
}
