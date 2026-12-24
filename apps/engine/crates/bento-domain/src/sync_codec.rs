//! Wire encodings used inside sync payloads (unpadded base64url, little-endian float32 vectors), plus the lenient
//! conversions (`str()`, `int()`, `float()`, `repr(float)` semantics) that the decoders apply to JSON values, so a
//! payload is accepted or rejected exactly as payloads written by earlier Bento versions expect.

use base64::Engine;
use base64::alphabet;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE_NO_PAD};
use serde_json::Value;

use crate::errors::DomainError;

/// Lenient decoder (trailing bits allowed) so a non-canonical string reaches the canonical check.
const URL_SAFE_LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub fn b64url_encode(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// Strict unpadded base64url (the format of every sync/keys payload field).
pub fn b64url_decode(text: &str) -> Result<Vec<u8>, DomainError> {
    let charset_ok = text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !charset_ok || text.len() % 4 == 1 {
        return Err(DomainError::validation_failed(
            "Expected an unpadded base64url string",
            None,
        ));
    }
    let decoded = URL_SAFE_LENIENT
        .decode(text)
        .map_err(|_| DomainError::validation_failed("Expected an unpadded base64url string", None))?;
    if b64url_encode(&decoded) != text {
        return Err(DomainError::validation_failed("Non-canonical base64url string", None));
    }
    Ok(decoded)
}

/// Little-endian float32 (each value rounds to the nearest `f32`).
pub fn encode_vector(vector: &[f64]) -> String {
    let mut raw = Vec::with_capacity(vector.len() * 4);
    for value in vector {
        raw.extend_from_slice(&(*value as f32).to_le_bytes());
    }
    b64url_encode(&raw)
}

pub fn decode_vector(text: &str, dimensions: i64) -> Result<Vec<f64>, DomainError> {
    let raw = b64url_decode(text)?;
    if dimensions < 1 || dimensions.checked_mul(4) != Some(raw.len() as i64) {
        return Err(DomainError::validation_failed(
            "Embedding vector does not match its dimensions",
            None,
        ));
    }
    let vector: Vec<f64> = raw
        .chunks_exact(4)
        .map(|chunk| f64::from(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])))
        .collect();
    if !vector.iter().all(|value| value.is_finite()) {
        return Err(DomainError::validation_failed(
            "Embedding vector contains non-finite values",
            None,
        ));
    }
    Ok(vector)
}

// --------------------------------------------------------------------------------------
// Conversions over JSON values

/// Why a conversion failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConversionError {
    #[error("TypeError")]
    Type,
    #[error("ValueError")]
    Value,
}

impl ConversionError {
    /// The error class name (`ValueError` / `TypeError`), as reported in error details.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Type => "TypeError",
            Self::Value => "ValueError",
        }
    }
}

/// Float text (`repr(float)` rules, also the JSON form of a finite float): shortest round-trip digits, fixed notation
/// for decimal exponents in [-4, 16), else `1e+16` / `1e-05` style.
pub fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let formatted = format!("{value:e}");
    let (mantissa, exponent) = formatted.split_once('e').unwrap_or((formatted.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.trim_start_matches('-').chars().filter(|c| *c != '.').collect();
    let sign = if negative { "-" } else { "" };
    if digits.chars().all(|c| c == '0') {
        return format!("{sign}0.0");
    }
    let decpt = exponent + 1;
    let length = digits.len() as i32;
    let body = if decpt > -4 && decpt <= 16 {
        if decpt <= 0 {
            format!("0.{}{}", "0".repeat((-decpt) as usize), digits)
        } else if decpt >= length {
            format!("{}{}.0", digits, "0".repeat((decpt - length) as usize))
        } else {
            format!("{}.{}", &digits[..decpt as usize], &digits[decpt as usize..])
        }
    } else {
        let exp = decpt - 1;
        let mantissa = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.clone()
        };
        let exp_sign = if exp < 0 { '-' } else { '+' };
        format!("{mantissa}e{exp_sign}{:02}", exp.abs())
    };
    format!("{sign}{body}")
}

fn quoted_repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn value_repr(value: &Value) -> String {
    match value {
        Value::String(text) => quoted_repr(text),
        other => display_str(other),
    }
}

/// Display text of a decoded JSON value (`None`, `True`, `False` for null and booleans).
pub fn display_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(int) = number.as_u64() {
                int.to_string()
            } else {
                float_repr(number.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(text) => text.clone(),
        Value::Array(items) => format!("[{}]", items.iter().map(value_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, item)| format!("{}: {}", quoted_repr(key), value_repr(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Integer literal of a string: surrounding whitespace, an optional sign, ASCII digits with single `_`
/// separators.
fn int_from_str(text: &str) -> Result<i64, ConversionError> {
    let trimmed = text.trim_matches(crate::search_terms::is_space_char);
    let (negative, body) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return Err(ConversionError::Value);
    }
    if !body.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return Err(ConversionError::Value);
    }
    let digits: String = body.chars().filter(|c| *c != '_').collect();
    let magnitude: i128 = digits.parse().map_err(|_| ConversionError::Value)?;
    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).map_err(|_| ConversionError::Value)
}

/// Integer of a decoded JSON value (floats truncate toward zero, booleans are 0/1).
pub fn coerce_int(value: &Value) -> Result<i64, ConversionError> {
    match value {
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                return Ok(int);
            }
            if number.as_u64().is_some() {
                return Err(ConversionError::Value);
            }
            let float = number.as_f64().ok_or(ConversionError::Value)?;
            if !float.is_finite() || float.trunc() < i64::MIN as f64 || float.trunc() >= i64::MAX as f64 {
                return Err(ConversionError::Value);
            }
            Ok(float.trunc() as i64)
        }
        Value::String(text) => int_from_str(text),
        _ => Err(ConversionError::Type),
    }
}

/// Float of a decoded JSON value.
pub fn coerce_float(value: &Value) -> Result<f64, ConversionError> {
    match value {
        Value::Bool(flag) => Ok(if *flag { 1.0 } else { 0.0 }),
        Value::Number(number) => number.as_f64().ok_or(ConversionError::Value),
        Value::String(text) => {
            let trimmed = text.trim_matches(crate::search_terms::is_space_char);
            if trimmed.is_empty() || trimmed.starts_with('_') || trimmed.ends_with('_') || trimmed.contains("__") {
                return Err(ConversionError::Value);
            }
            trimmed
                .replace('_', "")
                .parse::<f64>()
                .map_err(|_| ConversionError::Value)
        }
        _ => Err(ConversionError::Type),
    }
}

/// Numeric equality of a decoded JSON value and an integer (`1 == 1.0 == True`).
pub fn eq_int(value: Option<&Value>, expected: i64) -> bool {
    match value {
        Some(Value::Bool(flag)) => i64::from(*flag) == expected,
        Some(Value::Number(number)) => {
            if let Some(int) = number.as_i64() {
                int == expected
            } else {
                number.as_f64() == Some(expected as f64)
            }
        }
        _ => false,
    }
}

/// Truthiness of a decoded JSON value (null, false, zero and empty values are false).
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn b64url_encode_is_unpadded_url_safe() {
        for (data, encoded) in [
            (&b""[..], ""),
            (&b"\xfb"[..], "-w"),
            (&b"\xfb\xff"[..], "-_8"),
            (&b"\xfb\xff\xbf"[..], "-_-_"),
        ] {
            assert_eq!(b64url_encode(data), encoded);
            assert_eq!(b64url_decode(encoded).expect("canonical"), data);
        }
    }

    #[test]
    fn b64url_decode_is_strict() {
        for bad in ["a", "ab=", "a+b/", "-x", "ab c"] {
            assert!(b64url_decode(bad).is_err(), "{bad}");
        }
        let error = b64url_decode("-x").unwrap_err();
        assert_eq!(error.message, "Non-canonical base64url string");
    }

    #[test]
    fn vectors_round_trip_as_little_endian_float32() {
        let encoded = encode_vector(&[0.0, 1.0]);
        assert_eq!(encoded, "AAAAAAAAgD8");
        assert_eq!(decode_vector(&encoded, 2).expect("decodes"), vec![0.0, 1.0]);
        assert!(decode_vector(&encoded, 3).is_err());
        assert!(decode_vector(&encoded, 0).is_err());
        assert!(decode_vector(&encoded, i64::MAX).is_err());
        assert!(decode_vector(&encode_vector(&[f64::NAN]), 1).is_err());
    }

    #[test]
    fn float_repr_uses_shortest_round_trip_digits() {
        for (value, expected) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (-0.0, "-0.0"),
            (1e16, "1e+16"),
            (1234567890123456.0, "1234567890123456.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (123.456, "123.456"),
            (2.5e300, "2.5e+300"),
        ] {
            assert_eq!(float_repr(value), expected);
        }
    }

    #[test]
    fn value_conversions() {
        assert_eq!(display_str(&json!(5)), "5");
        assert_eq!(display_str(&json!(null)), "None");
        assert_eq!(display_str(&json!(1.5)), "1.5");
        assert_eq!(display_str(&json!(["a", 1])), "['a', 1]");
        assert_eq!(coerce_int(&json!(" 12 ")), Ok(12));
        assert_eq!(coerce_int(&json!(2.9)), Ok(2));
        assert_eq!(coerce_int(&json!(true)), Ok(1));
        assert_eq!(coerce_int(&json!("1.5")), Err(ConversionError::Value));
        assert_eq!(coerce_int(&json!(null)), Err(ConversionError::Type));
        assert_eq!(coerce_float(&json!("0.5")), Ok(0.5));
        assert!(eq_int(Some(&json!(1.0)), 1) && eq_int(Some(&json!(true)), 1) && !eq_int(None, 1));
    }

    #[test]
    fn codecs_are_strict_and_round_trip() {
        assert_eq!(
            b64url_decode(&b64url_encode(b"\xff\x00grant")).unwrap(),
            b"\xff\x00grant"
        );
        for bad in ["abc=", "a+b/", "a", "ab$"] {
            assert!(b64url_decode(bad).is_err(), "{bad}");
        }
        let vector = [0.5, -1.25, 3.0];
        assert_eq!(decode_vector(&encode_vector(&vector), 3).unwrap(), vector.to_vec());
        assert!(decode_vector(&encode_vector(&vector), 4).is_err());
        assert!(decode_vector(&b64url_encode(&f32::NAN.to_le_bytes()), 1).is_err());
    }
}
