//! Viewer-facing summary of the EXIF tags stored with an asset
//! (`Asset.metadata.exif`).
//!
//! The stored map uses Pillow-style tag names (IFD0 + Exif sub-IFD + GPS IFD), the format earlier Bento versions
//! wrote. Older rows keep rationals as strings
//! ("0.01"), newer ones as floats; both parse. Anything malformed is left out rather than guessed.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use unicode_normalization::char::is_public_assigned;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExifSummary {
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub lens_model: Option<String>,
    pub exposure_time_s: Option<f64>,
    /// "1/250" for sub-second exposures, "2" (seconds) otherwise.
    pub exposure_display: Option<String>,
    pub f_number: Option<f64>,
    pub iso: Option<i64>,
    pub focal_length_mm: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

impl ExifSummary {
    pub fn empty(&self) -> bool {
        *self == ExifSummary::default()
    }
}

/// ASCII tags whose declared EXIF tag length is not 1. The Rust engine briefly stored them as one-element lists
/// (`"GPSLatitudeRef": ["S"]`); earlier Bento versions and the fixed engine store one string.
pub const LISTED_TEXT_TAGS: &[&str] = &[
    "GPSLatitudeRef",
    "GPSLongitudeRef",
    "GPSSatellites",
    "GPSStatus",
    "GPSMeasureMode",
    "GPSSpeedRef",
    "GPSTrackRef",
    "GPSImgDirectionRef",
    "GPSMapDatum",
    "GPSDestLatitudeRef",
    "GPSDestLongitudeRef",
    "GPSDestBearingRef",
    "GPSDestDistanceRef",
    "GPSDateStamp",
];

/// A text tag value: a string, or a one-element list holding one (the shape of [`LISTED_TEXT_TAGS`] in rows the
/// Rust engine wrote before the fix, which peers may still send).
pub fn text_value(value: Option<&Value>) -> Option<&str> {
    match value? {
        Value::String(text) => Some(text),
        Value::Array(items) if items.len() == 1 => items[0].as_str(),
        _ => None,
    }
}

/// Unwrap [`LISTED_TEXT_TAGS`] stored as one-element string lists. Returns whether anything changed.
pub fn normalize_listed_text_tags(exif: &mut Map<String, Value>) -> bool {
    let mut changed = false;
    for tag in LISTED_TEXT_TAGS {
        let Some(value) = exif.get_mut(*tag) else {
            continue;
        };
        let Value::Array(items) = value else {
            continue;
        };
        let [Value::String(text)] = items.as_slice() else {
            continue;
        };
        *value = Value::String(text.clone());
        changed = true;
    }
    changed
}

pub fn summarize_exif(exif: Option<&Map<String, Value>>) -> Option<ExifSummary> {
    let exif = exif.filter(|map| !map.is_empty())?;
    let exposure = number(exif.get("ExposureTime")).filter(|value| *value > 0.0);
    let mut latitude = coordinate(exif.get("GPSLatitude"), exif.get("GPSLatitudeRef"), "S", 90.0);
    let mut longitude = coordinate(exif.get("GPSLongitude"), exif.get("GPSLongitudeRef"), "W", 180.0);
    if latitude.is_none() || longitude.is_none() {
        latitude = None;
        longitude = None;
    }
    let iso_raw = match exif.get("ISOSpeedRatings") {
        Some(value) => Some(value),
        None => exif.get("PhotographicSensitivity"),
    };
    let iso = number(iso_raw);
    let summary = ExifSummary {
        camera_make: text(exif.get("Make")),
        camera_model: text(exif.get("Model")),
        lens_model: text(exif.get("LensModel")),
        exposure_time_s: exposure,
        exposure_display: exposure.map(exposure_display),
        f_number: positive(exif.get("FNumber")),
        iso: iso.filter(|value| *value > 0.0).map(|value| value.trunc() as i64),
        focal_length_mm: positive(exif.get("FocalLength")),
        latitude,
        longitude,
    };
    if summary.empty() { None } else { Some(summary) }
}

/// Whether one character is printable: not a control/format/separator/unassigned/private character,
/// except the ASCII space.
fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    if !is_public_assigned(c) {
        return false;
    }
    // Format characters (Cf) and surrogates never appear in a Rust string except Cf.
    !matches!(
        c,
        '\u{00ad}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061c}'
            | '\u{06dd}'
            | '\u{070f}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

fn text(value: Option<&Value>) -> Option<String> {
    let raw = text_value(value)?;
    let printable: String = raw.chars().filter(|c| is_printable(*c)).collect();
    let cleaned = printable.trim().trim_matches('\0').trim();
    let cut: String = cleaned.chars().take(120).collect();
    if cut.is_empty() { None } else { Some(cut) }
}

fn number(value: Option<&Value>) -> Option<f64> {
    let mut value = value?;
    if let Value::Array(items) = value {
        if let Some(first) = items.first() {
            value = first;
        }
    }
    let parsed = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(raw) => parse_number_text(raw.trim())?,
        _ => return None,
    };
    if parsed.is_finite() { Some(parsed) } else { None }
}

/// `float(Fraction(text))` when the text has a `/`, `float(text)` otherwise.
fn parse_number_text(text: &str) -> Option<f64> {
    if text.contains('/') {
        let (numerator, denominator) = text.split_once('/')?;
        let numerator = parse_fraction_part(numerator.trim(), true)?;
        let denominator = parse_fraction_part(denominator.trim(), false)?;
        if denominator == 0 {
            return None;
        }
        return Some(numerator as f64 / denominator as f64);
    }
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    cleaned.parse::<f64>().ok()
}

fn parse_fraction_part(text: &str, signed: bool) -> Option<i128> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') if signed => (true, &text[1..]),
        Some(b'+') if signed => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    if !digits.chars().all(|c| c.is_ascii_digit() || c == '_') {
        return None;
    }
    let value: i128 = digits.replace('_', "").parse().ok()?;
    Some(if negative { -value } else { value })
}

fn positive(value: Option<&Value>) -> Option<f64> {
    number(value).filter(|n| *n > 0.0).map(|n| round_half_even(n, 2))
}

/// A position from outside the file (a Google Takeout sidecar), rounded to 6 decimals like EXIF positions.
/// `None` when it is not finite, out of range, or `0, 0` (Google's placeholder for "no location").
pub fn external_gps_position(lat: f64, lon: f64) -> Option<(f64, f64)> {
    let usable = lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0;
    (usable && (lat, lon) != (0.0, 0.0)).then(|| (round_half_even(lat, 6), round_half_even(lon, 6)))
}

/// Round half to even at `digits` decimals (correctly rounded through the decimal representation).
pub(crate) fn round_half_even(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse().unwrap_or(value)
}

/// General format `{value:g}` (6 significant digits, trailing zeros removed).
pub(crate) fn format_g(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if !value.is_finite() {
        return if value.is_nan() {
            "nan".into()
        } else if value > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-4..6).contains(&exponent) {
        let decimals = (5 - exponent).max(0) as usize;
        strip_zeros(&format!("{value:.decimals$}"))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", strip_zeros(mantissa), exponent.abs())
    }
}

fn strip_zeros(text: &str) -> String {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text.to_string()
    }
}

fn exposure_display(seconds: f64) -> String {
    if seconds >= 1.0 {
        return format_g(seconds);
    }
    format!("1/{}", (1.0 / seconds).round_ties_even() as i64)
}

fn coordinate(value: Option<&Value>, reference: Option<&Value>, negative: &str, limit: f64) -> Option<f64> {
    let Some(Value::Array(items)) = value else {
        return None;
    };
    if !(1..=3).contains(&items.len()) {
        return None;
    }
    let mut degrees = 0.0_f64;
    for (index, item) in items.iter().enumerate() {
        let part = number(Some(item))?;
        if part < 0.0 {
            return None;
        }
        degrees += part / 60_f64.powi(index as i32);
    }
    if let Some(reference) = text_value(reference) {
        if reference.trim().to_uppercase() == negative {
            degrees = -degrees;
        }
    }
    if degrees.abs() > limit {
        return None;
    }
    Some(round_half_even(degrees, 6))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_gps_position_rounds_and_rejects_placeholders() {
        assert_eq!(
            external_gps_position(4.60971234567, -74.08175987654),
            Some((4.609712, -74.08176))
        );
        assert_eq!(external_gps_position(-90.0, 180.0), Some((-90.0, 180.0)));
        for (lat, lon) in [
            (0.0, 0.0),
            (90.5, 0.0),
            (0.0, -180.5),
            (f64::NAN, 1.0),
            (1.0, f64::INFINITY),
        ] {
            assert_eq!(external_gps_position(lat, lon), None, "{lat}, {lon}");
        }
    }
    use serde_json::json;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn summary_parses_camera_exposure_and_gps() {
        let exif = map(json!({
            "Make": "Google\u{0000}",
            "Model": "Pixel 8",
            "LensModel": "Pixel 8 back camera",
            "ExposureTime": 0.004,
            "FNumber": "1.68",
            "ISOSpeedRatings": 64,
            "FocalLength": 6.9,
            "GPSLatitude": [4.0, 36.0, 35.4],
            "GPSLatitudeRef": "N",
            "GPSLongitude": [74.0, 4.0, 15.0],
            "GPSLongitudeRef": "W",
        }));
        let summary = summarize_exif(Some(&exif)).unwrap();
        assert_eq!(summary.camera_make.as_deref(), Some("Google"));
        assert_eq!(summary.camera_model.as_deref(), Some("Pixel 8"));
        assert_eq!(summary.lens_model.as_deref(), Some("Pixel 8 back camera"));
        assert_eq!(summary.exposure_display.as_deref(), Some("1/250"));
        assert_eq!(summary.f_number, Some(1.68));
        assert_eq!(summary.iso, Some(64));
        assert_eq!(summary.focal_length_mm, Some(6.9));
        assert_eq!(summary.latitude, Some(4.609833));
        assert_eq!(summary.longitude, Some(-74.070833));
    }

    #[test]
    fn summary_accepts_legacy_string_rationals_and_long_exposures() {
        let exif = map(json!({"ExposureTime": "2.0", "FNumber": "28/10"}));
        let summary = summarize_exif(Some(&exif)).unwrap();
        assert_eq!(summary.exposure_display.as_deref(), Some("2"));
        assert_eq!(summary.f_number, Some(2.8));
    }

    #[test]
    fn summary_drops_malformed_values() {
        assert_eq!(summarize_exif(None), None);
        assert_eq!(
            summarize_exif(Some(&map(json!({"DateTime": "2024:01:01 00:00:00"})))),
            None
        );
        let exif = map(json!({
            "Model": "X",
            "GPSLatitude": [95.0, 0, 0],
            "GPSLongitude": [1.0],
            "ISOSpeedRatings": true,
        }));
        let summary = summarize_exif(Some(&exif)).unwrap();
        assert_eq!((summary.latitude, summary.longitude, summary.iso), (None, None, None));
    }

    #[test]
    fn one_element_text_lists_read_as_their_string() {
        let exif = map(json!({
            "Model": ["Pixel 8"],
            "GPSLatitude": [33.0, 52.0, 4.2],
            "GPSLatitudeRef": ["S"],
            "GPSLongitude": [151.0, 12.0, 26.0],
            "GPSLongitudeRef": ["W"],
        }));
        let summary = summarize_exif(Some(&exif)).unwrap();
        assert_eq!(summary.camera_model.as_deref(), Some("Pixel 8"));
        assert_eq!(summary.latitude, Some(-33.867833));
        assert_eq!(summary.longitude, Some(-151.207222));
        assert_eq!(text_value(Some(&json!(["a", "b"]))), None);
        assert_eq!(text_value(Some(&json!([1]))), None);
    }

    #[test]
    fn normalize_unwraps_only_listed_text_tags() {
        let mut exif = map(json!({
            "GPSLatitudeRef": ["S"],
            "GPSDateStamp": ["2024:03:05"],
            "GPSLongitudeRef": "W",
            "GPSProcessingMethod": ["4153434949"],
            "GPSTimeStamp": [1.0, 2.0, 3.0],
        }));
        assert!(normalize_listed_text_tags(&mut exif));
        assert_eq!(exif["GPSLatitudeRef"], json!("S"));
        assert_eq!(exif["GPSDateStamp"], json!("2024:03:05"));
        assert_eq!(exif["GPSLongitudeRef"], json!("W"));
        assert_eq!(exif["GPSProcessingMethod"], json!(["4153434949"]));
        assert_eq!(exif["GPSTimeStamp"], json!([1.0, 2.0, 3.0]));
        assert!(!normalize_listed_text_tags(&mut exif));
    }

    #[test]
    fn format_g_matches_general_format() {
        assert_eq!(format_g(2.0), "2");
        assert_eq!(format_g(2.5), "2.5");
        assert_eq!(format_g(30.0), "30");
        assert_eq!(format_g(1234567.0), "1.23457e+06");
        assert_eq!(format_g(0.0001), "0.0001");
        assert_eq!(format_g(0.00001), "1e-05");
    }

    #[test]
    fn fractions_reject_division_by_zero() {
        assert_eq!(parse_number_text("1/0"), None);
        assert_eq!(parse_number_text("1/250"), Some(0.004));
        assert_eq!(parse_number_text("1.5/2"), None);
    }
}
