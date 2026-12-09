//! Repair of EXIF text tags the Rust engine stored as one-element lists (`"GPSLatitudeRef": ["S"]`).
//!
//! Before the fix, `exif_json_value` kept ASCII tags whose EXIF tag length is not 1 as lists
//! ([`LISTED_TEXT_TAGS`]). The derived columns then lost information: `gps_lat`/`gps_lon` lost their sign (the
//! reference did not read as `S`/`W`) and the GPS date (`GPSDateStamp`) did not count as capture evidence, so a photo
//! without `OffsetTimeOriginal` got an `exif_zone` capture instead of `exif_gps`.
//!
//! [`repair_asset`] rebuilds those values from the stored EXIF alone, deterministically, so every device reaches
//! the same row: the catalog repair ([`repair_listed_exif_text`], a post-head data repair) and sync apply (rows sent
//! by a peer that still runs the old engine) both use it. Capture times only move from `exif_zone` to `exif_gps`;
//! user dates (`taken_source = 'user'`) and every other source are left alone.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde_json::{Map, Value};

use bento_domain::exif::{normalize_listed_text_tags, summarize_exif};
use bento_domain::photo_time::{CaptureEvidence, CaptureSource, CaptureTime, resolve_capture_time};

use crate::db::engine::DbError;
use crate::db::models::{JsonDumpStyle, dump_json, format_datetime, parse_datetime};
use crate::media::metadata::{capture_fields, gps_datetime_utc};

/// The repaired values of one asset.
#[derive(Debug, Clone, PartialEq)]
pub struct RepairedAsset {
    pub exif: Map<String, Value>,
    /// `(gps_lat, gps_lon)` derived from the repaired EXIF, when it has a position.
    pub gps: Option<(f64, f64)>,
    /// The capture time that replaces a stored `exif_zone` one, when the GPS date now yields `exif_gps`.
    pub capture: Option<CaptureTime>,
}

/// `None` when `exif` has no listed tag stored as a list (nothing to repair).
///
/// `taken_source` and `created_at` are the stored values; `created_at` stands in for the upload time, which only
/// bounds how far in the future a capture may be.
pub fn repair_asset(
    exif: &Map<String, Value>,
    taken_source: Option<&str>,
    created_at: Option<DateTime<Utc>>,
) -> Option<RepairedAsset> {
    let mut repaired = exif.clone();
    if !normalize_listed_text_tags(&mut repaired) {
        return None;
    }
    let gps = summarize_exif(Some(&repaired)).and_then(|summary| summary.latitude.zip(summary.longitude));
    let capture = match (taken_source, created_at) {
        (Some(source), Some(created_at)) if source == CaptureSource::ExifZone.as_str() => {
            gps_capture(&repaired, created_at)
        }
        _ => None,
    };
    Some(RepairedAsset {
        exif: repaired,
        gps,
        capture,
    })
}

/// The `exif_gps` capture ingestion would have resolved. A stored `exif_zone` means the EXIF offset and the
/// MediaStore date gave nothing, so only the GPS date can change the outcome.
fn gps_capture(exif: &Map<String, Value>, uploaded_at: DateTime<Utc>) -> Option<CaptureTime> {
    let gps = gps_datetime_utc(exif.get("GPSDateStamp"), exif.get("GPSTimeStamp"))?;
    let (original, offset, subsec) = capture_fields(exif);
    let mut evidence = CaptureEvidence::new("", uploaded_at);
    evidence.exif_datetime_original = original;
    evidence.exif_offset = offset;
    evidence.exif_subsec = subsec;
    evidence.gps_datetime_utc = Some(gps);
    let capture = resolve_capture_time(&evidence);
    (capture.source == CaptureSource::ExifGps).then_some(capture)
}

/// Repair every asset of the catalog with listed EXIF text tags stored as lists. Writes no sync ops and no field
/// clocks: every device repairs its own copy to the same values. Returns the number of repaired assets.
pub fn repair_listed_exif_text(connection: &Connection) -> Result<usize, DbError> {
    type Row = (String, String, Option<String>, Option<String>);
    let rows: Vec<Row> = {
        // Every listed tag is a GPS tag; the filter only skips rows that cannot match.
        let mut statement = connection.prepare(
            "SELECT id, exif, taken_source, created_at FROM assets \
             WHERE exif IS NOT NULL AND instr(exif, '\"GPS') > 0",
        )?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    let now = format_datetime(&Utc::now());
    let mut repaired_count = 0;
    for (id, exif_text, taken_source, created_at) in rows {
        let Ok(Value::Object(exif)) = serde_json::from_str::<Value>(&exif_text) else {
            continue;
        };
        let created_at = created_at.as_deref().and_then(parse_datetime);
        let Some(repaired) = repair_asset(&exif, taken_source.as_deref(), created_at) else {
            continue;
        };
        let exif_json = dump_json(&Value::Object(repaired.exif), JsonDumpStyle::DEFAULT);
        connection.execute(
            "UPDATE assets SET exif = ?1, updated_at = ?2 WHERE id = ?3",
            params![exif_json, now, id],
        )?;
        if let Some((lat, lon)) = repaired.gps {
            connection.execute(
                "UPDATE assets SET gps_lat = ?1, gps_lon = ?2 WHERE id = ?3",
                params![lat, lon, id],
            )?;
        }
        if let Some(capture) = repaired.capture {
            connection.execute(
                "UPDATE assets SET taken_at = ?1, taken_offset_min = ?2, taken_local = ?3, taken_source = ?4 \
                 WHERE id = ?5",
                params![
                    format_datetime(&capture.taken_at),
                    capture.offset_min,
                    capture.taken_local,
                    capture.source.as_str(),
                    id
                ],
            )?;
        }
        repaired_count += 1;
    }
    Ok(repaired_count)
}

#[cfg(test)]
#[path = "exif_repair_tests.rs"]
mod tests;
