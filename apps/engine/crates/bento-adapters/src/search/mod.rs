//! Port of `bento/adapters/search/`.
//!
//! Besides the `pub mod` lines, this file holds the small SQL helpers the three search modules share (the Python
//! modules got them from SQLAlchemy): the session scope over [`Database`], SQLAlchemy's `DateTime` text format,
//! `LIKE` escaping for `contains(..., autoescape=True)` and Python's `json.dumps(..., sort_keys=True,
//! ensure_ascii=False)`.
pub mod composite;
pub mod sqlite_fts;
pub mod sqlite_vec;

use chrono::{DateTime, NaiveDateTime, Timelike, Utc};
use rusqlite::Connection;
use serde_json::Value;

use bento_domain::errors::DomainError;

use crate::db::Database;

/// `session_scope(factory)`: one transaction, committed when `f` succeeds and rolled back when it fails.
pub(crate) fn session<T>(
    db: &Database,
    f: impl FnOnce(&Connection) -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    db.transaction(|tx| f(tx))
}

/// A SQLite failure as a domain error (Python let SQLAlchemy errors surface as 500s).
pub(crate) fn sql_err(error: rusqlite::Error) -> DomainError {
    tracing::warn!(error = %error, "Search index database error");
    DomainError { code: "internal_error".to_string(), message: "Database error".to_string(), details: Default::default() }
}

/// `ValueError` / `RuntimeError` of the Python adapters, as a domain error with the same message.
pub(crate) fn value_error(message: impl Into<String>) -> DomainError {
    DomainError { code: "validation_failed".to_string(), message: message.into(), details: Default::default() }
}

/// SQLAlchemy's SQLite `DateTime` storage format (`2026-01-01 12:00:00.000000`, UTC wall time, no offset).
pub(crate) fn format_timestamp(value: &DateTime<Utc>) -> String {
    value.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

/// A datetime bound by the `sqlite3` module's default adapter (`datetime.isoformat(" ")`), as raw `text()`
/// statements did in Python: `2026-01-01 12:00:00+00:00`, microseconds only when non-zero.
pub(crate) fn format_isoformat_space(value: &DateTime<Utc>) -> String {
    if value.nanosecond() / 1000 == 0 {
        value.format("%Y-%m-%d %H:%M:%S+00:00").to_string()
    } else {
        value.format("%Y-%m-%d %H:%M:%S%.6f+00:00").to_string()
    }
}

/// Reads a stored datetime: SQLAlchemy's format, ISO 8601 with `T`, with or without an offset (naive is UTC).
pub(crate) fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let text = raw.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Some(parsed.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%:z"] {
        if let Ok(parsed) = DateTime::parse_from_str(text, format) {
            return Some(parsed.with_timezone(&Utc));
        }
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(text, format) {
            return Some(parsed.and_utc());
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0).map(|value| value.and_utc());
    }
    None
}

/// The `DateTime` stored in a column, or the Unix epoch when it is missing or unreadable.
pub(crate) fn timestamp_or_epoch(raw: Option<&str>) -> DateTime<Utc> {
    raw.and_then(parse_timestamp).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

/// The bound value of SQLAlchemy's `column.contains(value, autoescape=True)`, used as
/// `column LIKE '%' || ? || '%' ESCAPE '/'`.
pub(crate) fn like_contains_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '/' | '%' | '_') {
            out.push('/');
        }
        out.push(ch);
    }
    out
}

/// Python's `json.dumps(value, ensure_ascii=False, sort_keys=True)` (default separators `, ` and `: `).
pub(crate) fn python_json_dumps(value: &Value) -> String {
    let mut out = String::new();
    write_python_json(value, &mut out);
    out
}

fn write_python_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                out.push_str(&number.to_string());
            } else if let Some(float) = number.as_f64() {
                out.push_str(&python_float_repr(float));
            } else {
                out.push_str(&number.to_string());
            }
        }
        Value::String(text) => write_python_json_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_python_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_python_json_string(key, out);
                out.push_str(": ");
                write_python_json(&map[key.as_str()], out);
            }
            out.push('}');
        }
    }
}

fn write_python_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// Python's `repr(float)`: the shortest round-trip digits, scientific notation below 1e-4 and from 1e16.
pub(crate) fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() };
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0.0".to_string() } else { "0.0".to_string() };
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((scientific.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|ch| ch.is_ascii_digit()).collect();
    let sign = if negative { "-" } else { "" };
    if (-4..16).contains(&exponent) {
        let point = exponent + 1;
        let body = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if (point as usize) >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        format!("{sign}{body}")
    } else {
        let mantissa_text =
            if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        let exponent_sign = if exponent < 0 { "-" } else { "+" };
        format!("{sign}{mantissa_text}e{exponent_sign}{:02}", exponent.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn json_dumps_matches_python() {
        let value = json!({"b": 1, "a": {"z": [1.5, "ñ\n"], "y": null}, "c": true});
        assert_eq!(python_json_dumps(&value), r#"{"a": {"y": null, "z": [1.5, "ñ\n"]}, "b": 1, "c": true}"#);
    }

    #[test]
    fn float_repr_matches_python() {
        assert_eq!(python_float_repr(1.0), "1.0");
        assert_eq!(python_float_repr(0.1), "0.1");
        assert_eq!(python_float_repr(1e16), "1e+16");
        assert_eq!(python_float_repr(1.5e-5), "1.5e-05");
        assert_eq!(python_float_repr(0.0001), "0.0001");
        assert_eq!(python_float_repr(123456.789), "123456.789");
        assert_eq!(python_float_repr(-2.5), "-2.5");
    }

    #[test]
    fn timestamps_round_trip_in_sqlalchemy_format() {
        let value = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        assert_eq!(format_timestamp(&value), "2026-01-01 12:00:00.000000");
        assert_eq!(format_isoformat_space(&value), "2026-01-01 12:00:00+00:00");
        assert_eq!(parse_timestamp("2026-01-01 12:00:00.000000"), Some(value));
        assert_eq!(parse_timestamp("2026-01-01T12:00:00+00:00"), Some(value));
        assert_eq!(parse_timestamp("2026-01-01 12:00:00+00:00"), Some(value));
    }

    #[test]
    fn like_escape_uses_slash() {
        assert_eq!(like_contains_escape("a_b%c/d"), "a/_b/%c//d");
    }
}
