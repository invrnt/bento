//! Besides the `pub mod` lines, this file holds the small SQL helpers the three search modules share: the
//! session scope over [`Database`], the catalog's `DateTime` text format,
//! `LIKE` escaping for substring matches and JSON text with sorted keys and raw non-ASCII.
pub mod composite;
pub mod sqlite_fts;
pub mod sqlite_vec;

use chrono::{DateTime, Timelike, Utc};
use rusqlite::Connection;
use serde_json::Value;

use bento_domain::errors::DomainError;

use crate::db::engine::{Database, DbError};
use crate::db::models::{format_datetime, parse_datetime};

/// `session_scope(factory)`: one transaction, committed when `f` succeeds and rolled back when it fails.
pub(crate) fn session<T>(
    db: &Database,
    f: impl FnOnce(&Connection) -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    db.transaction(|session| f(session.conn()).map_err(DbError::Domain))
        .map_err(DomainError::from)
}

/// A SQLite failure as a domain error (surfaces as a 500).
pub(crate) fn sql_err(error: rusqlite::Error) -> DomainError {
    tracing::warn!(error = %error, "Search index database error");
    DomainError {
        code: "internal_error".to_string(),
        message: "Database error".to_string(),
        details: Default::default(),
    }
}

/// An invalid value or runtime failure, as a domain error with the same message.
pub(crate) fn value_error(message: impl Into<String>) -> DomainError {
    DomainError {
        code: "validation_failed".to_string(),
        message: message.into(),
        details: Default::default(),
    }
}

/// The catalog's `DateTime` storage format (`2026-01-01 12:00:00.000000`, UTC wall time, no offset).
pub(crate) fn format_timestamp(value: &DateTime<Utc>) -> String {
    format_datetime(value)
}

/// A datetime in the text form raw SQL statements of earlier Bento versions stored
/// (ISO-8601 with a space separator): `2026-01-01 12:00:00+00:00`, microseconds only when non-zero.
pub(crate) fn format_isoformat_space(value: &DateTime<Utc>) -> String {
    if value.nanosecond() / 1000 == 0 {
        value.format("%Y-%m-%d %H:%M:%S+00:00").to_string()
    } else {
        value.format("%Y-%m-%d %H:%M:%S%.6f+00:00").to_string()
    }
}

/// Reads a stored datetime (`db::models::parse_datetime`: the catalog format, ISO 8601, naive is UTC).
pub(crate) fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    parse_datetime(raw)
}

/// The `DateTime` stored in a column, or the Unix epoch when it is missing or unreadable.
pub(crate) fn timestamp_or_epoch(raw: Option<&str>) -> DateTime<Utc> {
    raw.and_then(parse_timestamp).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

/// The bound value of an escaped substring match, used as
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

/// JSON with sorted keys, raw non-ASCII and the spaced separators `, ` and `: ` (the indexed text format).
pub(crate) fn dump_json(value: &Value) -> String {
    let mut out = String::new();
    write_json_value(value, &mut out);
    out
}

fn write_json_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                out.push_str(&number.to_string());
            } else if let Some(float) = number.as_f64() {
                out.push_str(&float_repr(float));
            } else {
                out.push_str(&number.to_string());
            }
        }
        Value::String(text) => write_json_str(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_json_value(item, out);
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
                write_json_str(key, out);
                out.push_str(": ");
                write_json_value(&map[key.as_str()], out);
            }
            out.push('}');
        }
    }
}

fn write_json_str(text: &str, out: &mut String) {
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

/// Float text: the shortest round-trip digits, scientific notation below 1e-4 and from 1e16.
pub(crate) fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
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
        let mantissa_text = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.clone()
        };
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
    fn json_dumps_uses_spaced_separators() {
        let value = json!({"b": 1, "a": {"z": [1.5, "ñ\n"], "y": null}, "c": true});
        assert_eq!(
            dump_json(&value),
            r#"{"a": {"y": null, "z": [1.5, "ñ\n"]}, "b": 1, "c": true}"#
        );
    }

    #[test]
    fn float_repr_uses_shortest_round_trip_digits() {
        assert_eq!(float_repr(1.0), "1.0");
        assert_eq!(float_repr(0.1), "0.1");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(1.5e-5), "1.5e-05");
        assert_eq!(float_repr(0.0001), "0.0001");
        assert_eq!(float_repr(123456.789), "123456.789");
        assert_eq!(float_repr(-2.5), "-2.5");
    }

    #[test]
    fn timestamps_round_trip_in_catalog_format() {
        let value = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        assert_eq!(format_timestamp(&value), "2026-01-01 12:00:00.000000");
        assert_eq!(format_isoformat_space(&value), "2026-01-01 12:00:00+00:00");
        assert_eq!(parse_timestamp("2026-01-01 12:00:00.000000"), Some(value));
        assert_eq!(parse_timestamp("2026-01-01T12:00:00+00:00"), Some(value));
    }

    #[test]
    fn like_escape_uses_slash() {
        assert_eq!(like_contains_escape("a_b%c/d"), "a/_b/%c//d");
    }
}
