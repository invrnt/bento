//! Capture-time resolution for photos and videos (pure).
//!
//! Priority order follows `docs/design/photo-backup.md` §4; the person's edit
//! (priority 1) is `user_capture_time` / `shift_capture_time`.
//!
//! IANA zones resolve through the system tz database. The private [`tz`] module reads it
//! the same here (TZif files under `TZDIR` / `/usr/share/zoneinfo` and friends, or Android's bundled `tzdata`; on
//! Windows, which has none, the copy built into the engine), with `zoneinfo` semantics (`fold=0` for wall times in
//! gaps and overlaps, POSIX TZ footer rules after the last transition). An unknown zone, or a host without a tz
//! database, gives `None`, like an invalid zone name.

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Timelike, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::errors::DomainError;

pub const MAX_OFFSET_MIN: i64 = 14 * 60;
pub const MIN_PLAUSIBLE_YEAR: i32 = 1990;
/// `FUTURE_TOLERANCE` (one day).
pub fn future_tolerance() -> TimeDelta {
    TimeDelta::days(1)
}
/// `MTIME_FRESH_COPY_WINDOW` (60 s).
pub fn mtime_fresh_copy_window() -> TimeDelta {
    TimeDelta::seconds(60)
}
pub const FUTURE_TOLERANCE_SECONDS: i64 = 24 * 60 * 60;
pub const MTIME_FRESH_COPY_WINDOW_SECONDS: i64 = 60;
const DERIVED_OFFSET_STEP_S: i64 = 15 * 60;
const MAX_PARSED_YEAR: i32 = 9000;
/// Largest year a datetime can hold.
const MAX_YEAR: i32 = 9999;

crate::str_enum! {
    pub enum CaptureSource {
        User = "user",
        ExifOffset = "exif_offset",
        ExifMediastore = "exif_mediastore",
        ExifGps = "exif_gps",
        ExifZone = "exif_zone",
        VideoTag = "video_tag",
        Sidecar = "sidecar",
        Mediastore = "mediastore",
        Filename = "filename",
        FileMtime = "file_mtime",
        Upload = "upload",
    }
}

impl CaptureSource {
    /// Guessed rather than recorded by the camera: file name, file time or upload time.
    pub fn estimated(self) -> bool {
        matches!(
            self,
            CaptureSource::Filename | CaptureSource::FileMtime | CaptureSource::Upload
        )
    }

    /// Priority: 0 (`user`) is the most trusted.
    pub fn rank(self) -> i64 {
        CaptureSource::ALL
            .iter()
            .position(|source| *source == self)
            .unwrap_or(CaptureSource::ALL.len()) as i64
    }
}

/// Everything known about when a photo or video was taken. `uploaded_at` and the `*_utc` instants are UTC
/// (naive values are UTC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureEvidence {
    pub filename: String,
    pub uploaded_at: DateTime<Utc>,
    #[serde(default)]
    pub zone: Option<String>,
    #[serde(default)]
    pub exif_datetime_original: Option<String>,
    #[serde(default)]
    pub exif_offset: Option<String>,
    #[serde(default)]
    pub exif_subsec: Option<String>,
    #[serde(default)]
    pub gps_datetime_utc: Option<DateTime<Utc>>,
    #[serde(default)]
    pub video_creation_utc: Option<DateTime<Utc>>,
    #[serde(default)]
    pub video_offset_min: Option<i64>,
    /// Capture instant (epoch ms, UTC) from a metadata file next to the media (Google Takeout `photoTakenTime`).
    #[serde(default)]
    pub sidecar_taken_ms: Option<i64>,
    #[serde(default)]
    pub mediastore_taken_ms: Option<i64>,
    #[serde(default)]
    pub file_mtime: Option<DateTime<Utc>>,
}

impl CaptureEvidence {
    /// Evidence with only the file name and upload time.
    pub fn new(filename: impl Into<String>, uploaded_at: DateTime<Utc>) -> Self {
        Self {
            filename: filename.into(),
            uploaded_at,
            zone: None,
            exif_datetime_original: None,
            exif_offset: None,
            exif_subsec: None,
            gps_datetime_utc: None,
            video_creation_utc: None,
            video_offset_min: None,
            sidecar_taken_ms: None,
            mediastore_taken_ms: None,
            file_mtime: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CaptureTime {
    pub taken_at: DateTime<Utc>,
    pub offset_min: Option<i64>,
    /// Naive local wall time, fixed width (`YYYY-MM-DDTHH:MM:SS.ffffff`).
    pub taken_local: String,
    pub source: CaptureSource,
}

impl CaptureTime {
    /// The local day of `taken_local` (`None` when it does not start with an ISO date).
    pub fn local_date(&self) -> Option<NaiveDate> {
        let head: String = self.taken_local.chars().take(10).collect();
        parse_iso_date(&head)
    }
}

/// A date (and time) read from a file name; `value` is UTC when `is_utc`, a local wall time otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FilenameDate {
    pub value: NaiveDateTime,
    pub is_utc: bool,
    pub date_only: bool,
}

/// `YYYY-MM-DDTHH:MM:SS.ffffff` (always 26 characters for years 1-9999).
pub fn format_taken_local(local: NaiveDateTime) -> String {
    let micros = (local.nanosecond() % 1_000_000_000) / 1_000;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}",
        local.year(),
        local.month(),
        local.day(),
        local.hour(),
        local.minute(),
        local.second(),
        micros
    )
}

/// The person's own capture time (priority 1). `taken_local` is a naive wall time.
pub fn user_capture_time(taken_local: NaiveDateTime, offset_min: Option<i64>) -> Result<CaptureTime, DomainError> {
    if let Some(offset) = offset_min {
        if !offset_ok(offset) {
            return Err(DomainError::invalid("Capture offset must be within ±14 h"));
        }
    }
    from_local(taken_local, offset_min, CaptureSource::User)
        .ok_or_else(|| DomainError::invalid("Capture time is out of range"))
}

/// Moves a capture time by `delta`, keeping its offset; the result is a `user` capture.
pub fn shift_capture_time(current: &CaptureTime, delta: TimeDelta) -> Result<CaptureTime, DomainError> {
    let invalid = || {
        DomainError::validation_failed(
            "Capture time is out of range",
            crate::details! {"taken_local" => current.taken_local},
        )
    };
    let local = parse_iso_datetime(&current.taken_local).ok_or_else(invalid)?;
    let local = local
        .checked_add_signed(delta)
        .filter(|value| in_datetime_year_range(value.year()))
        .ok_or_else(invalid)?;
    let taken_at = current
        .taken_at
        .checked_add_signed(delta)
        .filter(|v| in_datetime_year_range(v.year()))
        .ok_or_else(invalid)?;
    Ok(CaptureTime {
        taken_at,
        offset_min: current.offset_min,
        taken_local: format_taken_local(local),
        source: CaptureSource::User,
    })
}

pub fn resolve_capture_time(evidence: &CaptureEvidence) -> CaptureTime {
    let uploaded_at = evidence.uploaded_at;
    let zone = evidence.zone.as_deref().and_then(tz::load);
    let zone = zone.as_deref();
    let latest = uploaded_at
        .checked_add_signed(future_tolerance())
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let plausible = |instant: DateTime<Utc>| instant.year() >= MIN_PLAUSIBLE_YEAR && instant <= latest;

    let exif_local = parse_exif_datetime(
        evidence.exif_datetime_original.as_deref(),
        evidence.exif_subsec.as_deref(),
    );
    if let Some(exif_local) = exif_local.filter(|value| value.year() >= MIN_PLAUSIBLE_YEAR) {
        if let Some(exif_offset) = parse_exif_offset(evidence.exif_offset.as_deref()) {
            if let Some(capture) = from_local(exif_local, Some(exif_offset), CaptureSource::ExifOffset) {
                if plausible(capture.taken_at) {
                    return capture;
                }
            }
        }
        let derived_from = [
            (from_ms(evidence.mediastore_taken_ms), CaptureSource::ExifMediastore),
            (evidence.gps_datetime_utc, CaptureSource::ExifGps),
        ];
        for (instant, source) in derived_from {
            let Some(instant) = instant.filter(|instant| plausible(*instant)) else {
                continue;
            };
            if let Some(offset) = derived_offset(exif_local, instant) {
                if let Some(capture) = from_instant(instant, Some(offset), source) {
                    return capture;
                }
            }
        }
        let offset = zone_offset_at_local(zone, exif_local);
        if let Some(capture) = from_local(exif_local, offset, CaptureSource::ExifZone) {
            if plausible(capture.taken_at) {
                return capture;
            }
        }
    }

    if let Some(instant) = evidence.video_creation_utc {
        if plausible(instant) {
            let offset = match evidence.video_offset_min {
                Some(tag_offset) if offset_ok(tag_offset) => Some(tag_offset),
                _ => zone_offset_at(zone, instant),
            };
            if let Some(capture) = from_instant(instant, offset, CaptureSource::VideoTag) {
                return capture;
            }
        }
    }

    if let Some(sidecar) = from_ms(evidence.sidecar_taken_ms) {
        if plausible(sidecar) {
            if let Some(capture) = from_instant(sidecar, zone_offset_at(zone, sidecar), CaptureSource::Sidecar) {
                return capture;
            }
        }
    }

    if let Some(mediastore) = from_ms(evidence.mediastore_taken_ms) {
        if plausible(mediastore) {
            if let Some(capture) = from_instant(mediastore, zone_offset_at(zone, mediastore), CaptureSource::Mediastore)
            {
                return capture;
            }
        }
    }

    if let Some(parsed) = parse_filename_datetime(&evidence.filename) {
        let capture = if parsed.is_utc {
            let instant = parsed.value.and_utc();
            from_instant(instant, zone_offset_at(zone, instant), CaptureSource::Filename)
        } else {
            from_local(
                parsed.value,
                zone_offset_at_local(zone, parsed.value),
                CaptureSource::Filename,
            )
        };
        if let Some(capture) = capture.filter(|capture| plausible(capture.taken_at)) {
            return capture;
        }
    }

    if let Some(mtime) = evidence.file_mtime {
        let fresh_after = uploaded_at
            .checked_sub_signed(mtime_fresh_copy_window())
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        if mtime < fresh_after && plausible(mtime) {
            if let Some(capture) = from_instant(mtime, zone_offset_at(zone, mtime), CaptureSource::FileMtime) {
                return capture;
            }
        }
    }

    let offset = zone_offset_at(zone, uploaded_at);
    from_instant(uploaded_at, offset, CaptureSource::Upload).unwrap_or_else(|| CaptureTime {
        taken_at: uploaded_at,
        offset_min: None,
        taken_local: format_taken_local(uploaded_at.naive_utc()),
        source: CaptureSource::Upload,
    })
}

// --- file names -----------------------------------------------------------------

struct FilenamePattern {
    regex: Regex,
    is_utc: bool,
    date_only: bool,
    /// A trailing `(?!\d)` (the regex engine has no lookaround; checked by hand).
    not_digit_after: bool,
}

static FILENAME_PATTERNS: Lazy<Vec<FilenamePattern>> = Lazy::new(|| {
    let pattern = |source: &str, is_utc: bool, date_only: bool, not_digit_after: bool| FilenamePattern {
        regex: Regex::new(source).expect("valid filename pattern"),
        is_utc,
        date_only,
        not_digit_after,
    };
    // (pattern with groups Y M D [h m s [ms]], is_utc, date_only)
    vec![
        pattern(
            r"(?i)^PXL_([0-9]{4})([0-9]{2})([0-9]{2})_([0-9]{2})([0-9]{2})([0-9]{2})([0-9]{3})",
            true,
            false,
            true,
        ),
        pattern(
            r"(?i)^(?:IMG|VID)-([0-9]{4})([0-9]{2})([0-9]{2})-WA[0-9]+",
            false,
            true,
            false,
        ),
        pattern(
            r"(?i)^(?:IMG|VID|PANO|MVIMG|BURST)_?([0-9]{4})([0-9]{2})([0-9]{2})_([0-9]{2})([0-9]{2})([0-9]{2})",
            false,
            false,
            true,
        ),
        pattern(
            r"(?i)_BURST([0-9]{4})([0-9]{2})([0-9]{2})([0-9]{2})([0-9]{2})([0-9]{2})",
            false,
            false,
            true,
        ),
        pattern(
            r"(?i)^Screenshot_([0-9]{4})-([0-9]{2})-([0-9]{2})-([0-9]{2})-([0-9]{2})-([0-9]{2})",
            false,
            false,
            true,
        ),
        pattern(
            r"(?i)^Screenshot_([0-9]{4})([0-9]{2})([0-9]{2})[-_]([0-9]{2})([0-9]{2})([0-9]{2})",
            false,
            false,
            true,
        ),
        pattern(
            r"(?i)^signal-([0-9]{4})-([0-9]{2})-([0-9]{2})-([0-9]{2})-?([0-9]{2})-?([0-9]{2})",
            false,
            false,
            true,
        ),
        pattern(
            r"^([0-9]{4})([0-9]{2})([0-9]{2})_([0-9]{2})([0-9]{2})([0-9]{2})",
            false,
            false,
            true,
        ),
    ]
});

fn is_decimal_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric())
}

/// First search match of `pattern` in `name` honoring the trailing `(?!\d)`: the groups of the first acceptable match.
fn search_groups(pattern: &FilenamePattern, name: &str) -> Option<Vec<i64>> {
    let mut start = 0;
    while start <= name.len() {
        let captures = pattern.regex.captures_at(name, start)?;
        let whole = captures.get(0)?;
        let next_is_digit = name[whole.end()..].chars().next().is_some_and(is_decimal_digit);
        if !pattern.not_digit_after || !next_is_digit {
            return captures
                .iter()
                .skip(1)
                .map(|group| group.and_then(|group| group.as_str().parse::<i64>().ok()))
                .collect();
        }
        // Retry from the next character, like the regex engine would.
        let step = name[whole.start()..].chars().next().map(char::len_utf8).unwrap_or(1);
        start = whole.start() + step;
    }
    None
}

/// Last component of a POSIX path (`PurePosixPath(path).name`).
fn posix_name(path: &str) -> &str {
    path.split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .last()
        .unwrap_or("")
}

fn in_datetime_year_range(year: i32) -> bool {
    (1..=MAX_YEAR).contains(&year)
}

/// A datetime from its parts; `None` when they are out of range.
fn make_datetime(parts: &[i64], micro: i64) -> Option<NaiveDateTime> {
    let field = |index: usize| -> Option<u32> { u32::try_from(*parts.get(index)?).ok() };
    let year = i32::try_from(*parts.first()?)
        .ok()
        .filter(|year| in_datetime_year_range(*year))?;
    let date = NaiveDate::from_ymd_opt(year, field(1)?, field(2)?)?;
    let time = NaiveTime::from_hms_micro_opt(field(3)?, field(4)?, field(5)?, u32::try_from(micro).ok()?)?;
    if field(3)? > 23 || field(4)? > 59 || field(5)? > 59 || micro >= 1_000_000 {
        return None;
    }
    Some(NaiveDateTime::new(date, time))
}

pub fn parse_filename_datetime(filename: &str) -> Option<FilenameDate> {
    let replaced = filename.replace('\\', "/");
    let name = posix_name(&replaced).trim();
    for pattern in FILENAME_PATTERNS.iter() {
        let Some(parts) = search_groups(pattern, name) else {
            continue;
        };
        let value = if pattern.date_only {
            make_datetime(&[parts[0], parts[1], parts[2], 12, 0, 0], 0)
        } else {
            let micro = parts.get(6).map(|ms| ms * 1000).unwrap_or(0);
            make_datetime(&parts, micro)
        };
        let value = value?;
        if value.year() > MAX_PARSED_YEAR {
            return None;
        }
        return Some(FilenameDate {
            value,
            is_utc: pattern.is_utc,
            date_only: pattern.date_only,
        });
    }
    None
}

// --- helpers --------------------------------------------------------------------

static EXIF_DATETIME: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^([0-9]{4})[:\-]([0-9]{2})[:\-]([0-9]{2})[ T]([0-9]{2}):([0-9]{2}):([0-9]{2})")
        .expect("valid EXIF datetime pattern")
});
static EXIF_OFFSET: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^([+-])([0-9]{2}):?([0-9]{2})$").expect("valid EXIF offset pattern"));

fn clean(raw: Option<&str>) -> String {
    raw.unwrap_or("").replace('\0', "").trim().to_string()
}

fn parse_exif_datetime(raw: Option<&str>, subsec: Option<&str>) -> Option<NaiveDateTime> {
    let cleaned = clean(raw);
    let captures = EXIF_DATETIME.captures(&cleaned)?;
    let parts: Vec<i64> = captures
        .iter()
        .skip(1)
        .map(|group| group.and_then(|g| g.as_str().parse().ok()))
        .collect::<Option<_>>()?;
    let value = make_datetime(&parts, 0)?;
    if value.year() > MAX_PARSED_YEAR {
        return None;
    }
    let digits = clean(subsec);
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        let mut padded: String = digits.chars().take(6).collect();
        while padded.len() < 6 {
            padded.push('0');
        }
        let micro: u32 = padded.parse().ok()?;
        return value.with_nanosecond(micro * 1_000);
    }
    Some(value)
}

fn parse_exif_offset(raw: Option<&str>) -> Option<i64> {
    let text = clean(raw);
    if text.eq_ignore_ascii_case("z") {
        return Some(0);
    }
    let captures = EXIF_OFFSET.captures(&text)?;
    let sign = if &captures[1] == "-" { -1 } else { 1 };
    let hours: i64 = captures[2].parse().ok()?;
    let minutes: i64 = captures[3].parse().ok()?;
    if minutes >= 60 {
        return None;
    }
    let offset = (hours * 60 + minutes) * sign;
    if offset_ok(offset) { Some(offset) } else { None }
}

fn offset_ok(offset_min: i64) -> bool {
    (-MAX_OFFSET_MIN..=MAX_OFFSET_MIN).contains(&offset_min)
}

/// The offset (rounded to 15 min) that turns the instant into the EXIF wall time.
fn derived_offset(local: NaiveDateTime, instant: DateTime<Utc>) -> Option<i64> {
    let wall = instant.naive_utc();
    let micros = local.signed_duration_since(wall).num_microseconds()?;
    let steps = (micros as f64 / 1_000_000.0 / DERIVED_OFFSET_STEP_S as f64).round_ties_even() as i64;
    let offset = (steps * DERIVED_OFFSET_STEP_S).div_euclid(60);
    if offset_ok(offset) { Some(offset) } else { None }
}

/// Whether an IANA zone name resolves on this device.
pub fn is_known_zone(name: &str) -> bool {
    tz::load(name).is_some()
}

/// The calendar day of an instant in an IANA zone; in UTC when the zone is not known.
pub fn local_date(instant: DateTime<Utc>, zone: Option<&str>) -> NaiveDate {
    let zone = zone.and_then(tz::load);
    let offset = zone_offset_at(zone.as_deref(), instant).unwrap_or(0);
    (instant.naive_utc() + TimeDelta::minutes(offset)).date()
}

fn zone_offset_at(zone: Option<&tz::TzData>, instant: DateTime<Utc>) -> Option<i64> {
    zone.map(|zone| zone.offset_at_utc(instant.timestamp()).div_euclid(60))
}

fn zone_offset_at_local(zone: Option<&tz::TzData>, local: NaiveDateTime) -> Option<i64> {
    zone.map(|zone| zone.offset_at_local(local.and_utc().timestamp()).div_euclid(60))
}

fn from_ms(ms: Option<i64>) -> Option<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp_millis(ms?).filter(|value| in_datetime_year_range(value.year()))
}

fn from_local(local: NaiveDateTime, offset_min: Option<i64>, source: CaptureSource) -> Option<CaptureTime> {
    let instant = local
        .and_utc()
        .checked_sub_signed(TimeDelta::minutes(offset_min.unwrap_or(0)))?;
    if !in_datetime_year_range(instant.year()) {
        return None;
    }
    Some(CaptureTime {
        taken_at: instant,
        offset_min,
        taken_local: format_taken_local(local),
        source,
    })
}

fn from_instant(instant: DateTime<Utc>, offset_min: Option<i64>, source: CaptureSource) -> Option<CaptureTime> {
    let local = instant
        .checked_add_signed(TimeDelta::minutes(offset_min.unwrap_or(0)))?
        .naive_utc();
    if !in_datetime_year_range(local.year()) {
        return None;
    }
    Some(CaptureTime {
        taken_at: instant,
        offset_min,
        taken_local: format_taken_local(local),
        source,
    })
}

fn parse_iso_date(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = text.get(range)?;
        if part.chars().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let year = i32::try_from(digits(0..4)?)
        .ok()
        .filter(|year| in_datetime_year_range(*year))?;
    NaiveDate::from_ymd_opt(year, digits(5..7)?, digits(8..10)?)
}

/// `datetime.fromisoformat` for naive values: `YYYY-MM-DD[THH:MM[:SS[.fff…]]]` (any one-character separator).
fn parse_iso_datetime(text: &str) -> Option<NaiveDateTime> {
    let date = parse_iso_date(text.get(..10)?)?;
    if text.len() == 10 {
        return date.and_hms_opt(0, 0, 0);
    }
    let rest = text.get(11..)?;
    let (clock, fraction) = match rest.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (rest, None),
    };
    let fields: Vec<&str> = clock.split(':').collect();
    if fields.len() < 2
        || fields.len() > 3
        || fields
            .iter()
            .any(|f| f.len() != 2 || !f.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let hour: u32 = fields[0].parse().ok()?;
    let minute: u32 = fields[1].parse().ok()?;
    let second: u32 = fields.get(2).map(|value| value.parse().ok()).unwrap_or(Some(0))?;
    let micro = match fraction {
        None => 0,
        Some(fraction) => {
            if fraction.is_empty() || fields.len() != 3 || !fraction.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let mut padded: String = fraction.chars().take(6).collect();
            while padded.len() < 6 {
                padded.push('0');
            }
            padded.parse().ok()?
        }
    };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    date.and_hms_micro_opt(hour, minute, second, micro)
}

/// Minimal IANA time zone support with `zoneinfo` semantics.
mod tz {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use chrono::{DateTime, Datelike, NaiveDate};
    use once_cell::sync::Lazy;

    const MAX_CACHED_ZONES: usize = 256;
    const DEFAULT_TZ_DIRS: &[&str] = &[
        "/usr/share/zoneinfo",
        "/usr/lib/zoneinfo",
        "/usr/share/lib/zoneinfo",
        "/etc/zoneinfo",
    ];
    const ANDROID_TZDATA: &[&str] = &[
        "/apex/com.android.tzdata/etc/tz/tzdata",
        "/apex/com.android.runtime/etc/tz/tzdata",
        "/data/misc/zoneinfo/current/tzdata",
        "/system/usr/share/zoneinfo/tzdata",
    ];

    static CACHE: Lazy<Mutex<HashMap<String, Option<Arc<TzData>>>>> = Lazy::new(|| Mutex::new(HashMap::new()));

    /// Loads an IANA zone by key (`America/Bogota`); `None` for invalid keys or zones that are not installed.
    pub(super) fn load(name: &str) -> Option<Arc<TzData>> {
        let key = name.trim();
        if !valid_key(key) {
            return None;
        }
        if let Ok(cache) = CACHE.lock() {
            if let Some(found) = cache.get(key) {
                return found.clone();
            }
        }
        let loaded = read_zone(key).and_then(|bytes| parse_tzif(&bytes)).map(Arc::new);
        if let Ok(mut cache) = CACHE.lock() {
            if cache.len() < MAX_CACHED_ZONES {
                cache.insert(key.to_string(), loaded.clone());
            }
        }
        loaded
    }

    fn valid_key(key: &str) -> bool {
        !key.is_empty()
            && key.len() <= 255
            && !key.starts_with('/')
            && key
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..")
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
    }

    fn tz_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        for variable in ["TZDIR"] {
            if let Some(value) = std::env::var_os(variable) {
                dirs.extend(std::env::split_paths(&value).filter(|path| path.is_absolute()));
            }
        }
        dirs.extend(DEFAULT_TZ_DIRS.iter().map(PathBuf::from));
        dirs
    }

    fn read_zone(key: &str) -> Option<Vec<u8>> {
        for dir in tz_dirs() {
            if let Ok(bytes) = std::fs::read(dir.join(key)) {
                if bytes.starts_with(b"TZif") {
                    return Some(bytes);
                }
            }
        }
        ANDROID_TZDATA
            .iter()
            .find_map(|path| read_android_tzdata(path, key))
            .or_else(|| bundled_zone(key))
    }

    #[cfg(windows)]
    fn bundled_zone(key: &str) -> Option<Vec<u8>> {
        jiff_tzdb::get(key).map(|(_, bytes)| bytes.to_vec())
    }

    /// Every other system has its own database, which gets the system's updates.
    #[cfg(not(windows))]
    fn bundled_zone(_key: &str) -> Option<Vec<u8>> {
        None
    }

    fn be_u32(data: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
    }

    /// Android's bundled `tzdata`: header `tzdataYYYYx\0`, index of 52-byte entries (name[40], start, length,
    /// unused), then the concatenated TZif files.
    fn read_android_tzdata(path: &str, key: &str) -> Option<Vec<u8>> {
        let data = std::fs::read(path).ok()?;
        if !data.starts_with(b"tzdata") {
            return None;
        }
        let index_offset = be_u32(&data, 12)? as usize;
        let data_offset = be_u32(&data, 16)? as usize;
        let mut entry = index_offset;
        while entry + 52 <= data_offset {
            let raw_name = data.get(entry..entry + 40)?;
            let end = raw_name.iter().position(|byte| *byte == 0).unwrap_or(40);
            if &raw_name[..end] == key.as_bytes() {
                let start = data_offset + be_u32(&data, entry + 40)? as usize;
                let length = be_u32(&data, entry + 44)? as usize;
                return data.get(start..start + length).map(<[u8]>::to_vec);
            }
            entry += 52;
        }
        None
    }

    /// A day-of-year rule of a POSIX TZ string, with its local time of day in seconds.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum RuleDate {
        /// `Jn`: 1-365, February 29 never counted.
        Julian1(i64),
        /// `n`: 0-365, February 29 counted in leap years.
        Julian0(i64),
        /// `Mm.w.d`: day `d` (0 = Sunday) of week `w` (5 = last) of month `m`.
        Month { month: u32, week: u32, weekday: u32 },
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) struct Rule {
        pub date: RuleDate,
        pub time: i64,
    }

    impl Rule {
        /// Local wall seconds since the epoch of this rule's moment in `year`.
        fn local_seconds(&self, year: i32) -> Option<i64> {
            let leap = NaiveDate::from_ymd_opt(year, 2, 29).is_some();
            let date = match self.date {
                RuleDate::Julian1(day) => {
                    let ordinal = day + if leap && day >= 60 { 1 } else { 0 };
                    NaiveDate::from_yo_opt(year, u32::try_from(ordinal).ok()?)?
                }
                RuleDate::Julian0(day) => NaiveDate::from_yo_opt(year, u32::try_from(day + 1).ok()?)?,
                RuleDate::Month { month, week, weekday } => {
                    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
                    let next = if month == 12 {
                        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
                    } else {
                        NaiveDate::from_ymd_opt(year, month + 1, 1)?
                    };
                    let days_in_month = (next - first).num_days() as u32;
                    let first_weekday = first.weekday().num_days_from_sunday();
                    let mut day = (weekday + 7 - first_weekday) % 7 + (week.max(1) - 1) * 7 + 1;
                    while day > days_in_month {
                        day -= 7;
                    }
                    NaiveDate::from_ymd_opt(year, month, day)?
                }
            };
            let epoch = NaiveDate::from_ymd_opt(1970, 1, 1)?;
            Some((date - epoch).num_days() * 86_400 + self.time)
        }
    }

    /// The footer rule of a TZif file. Offsets are seconds east of UTC.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) struct PosixTz {
        pub std: i64,
        pub dst: Option<(i64, Rule, Rule)>,
    }

    fn utc_year(ts: i64) -> i32 {
        DateTime::from_timestamp(ts, 0)
            .map(|value| value.year())
            .unwrap_or(1970)
    }

    impl PosixTz {
        pub(super) fn offset_at_utc(&self, ts: i64) -> i64 {
            let Some((dst, start_rule, end_rule)) = self.dst else {
                return self.std;
            };
            let year = utc_year(ts);
            let (Some(start), Some(end)) = (start_rule.local_seconds(year), end_rule.local_seconds(year)) else {
                return self.std;
            };
            let start = start - self.std;
            let end = end - dst;
            if is_dst(ts, start, end) { dst } else { self.std }
        }

        /// `fold=0` local lookup (POSIX TZ string rules).
        pub(super) fn offset_at_local(&self, ts: i64) -> i64 {
            let Some((dst, start_rule, end_rule)) = self.dst else {
                return self.std;
            };
            let year = utc_year(ts);
            let (Some(mut start), Some(mut end)) = (start_rule.local_seconds(year), end_rule.local_seconds(year))
            else {
                return self.std;
            };
            let dst_diff = dst - self.std;
            if dst_diff >= 0 {
                start += dst_diff;
            } else {
                end -= dst_diff;
            }
            if is_dst(ts, start, end) { dst } else { self.std }
        }
    }

    fn is_dst(ts: i64, start: i64, end: i64) -> bool {
        if start < end {
            start <= ts && ts < end
        } else {
            !(end <= ts && ts < start)
        }
    }

    struct Parser<'a> {
        text: &'a [u8],
        pos: usize,
    }

    impl Parser<'_> {
        fn peek(&self) -> Option<u8> {
            self.text.get(self.pos).copied()
        }

        fn eat(&mut self, byte: u8) -> bool {
            if self.peek() == Some(byte) {
                self.pos += 1;
                true
            } else {
                false
            }
        }

        fn done(&self) -> bool {
            self.pos >= self.text.len()
        }

        fn name(&mut self) -> Option<()> {
            if self.eat(b'<') {
                while self.peek()? != b'>' {
                    self.pos += 1;
                }
                self.pos += 1;
                return Some(());
            }
            let start = self.pos;
            while self.peek().is_some_and(|byte| byte.is_ascii_alphabetic()) {
                self.pos += 1;
            }
            if self.pos - start >= 3 { Some(()) } else { None }
        }

        fn number(&mut self, max_digits: usize) -> Option<i64> {
            let start = self.pos;
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) && self.pos - start < max_digits {
                self.pos += 1;
            }
            if self.pos == start {
                return None;
            }
            std::str::from_utf8(&self.text[start..self.pos]).ok()?.parse().ok()
        }

        /// `[+-]hh[:mm[:ss]]` in seconds (sign as written).
        fn duration(&mut self) -> Option<i64> {
            let sign = if self.eat(b'-') {
                -1
            } else {
                self.eat(b'+');
                1
            };
            let mut seconds = self.number(3)? * 3600;
            if self.eat(b':') {
                seconds += self.number(2)? * 60;
                if self.eat(b':') {
                    seconds += self.number(2)?;
                }
            }
            Some(sign * seconds)
        }

        fn rule(&mut self) -> Option<Rule> {
            let date = if self.eat(b'J') {
                RuleDate::Julian1(self.number(3)?)
            } else if self.eat(b'M') {
                let month = self.number(2)? as u32;
                if !self.eat(b'.') {
                    return None;
                }
                let week = self.number(1)? as u32;
                if !self.eat(b'.') {
                    return None;
                }
                let weekday = self.number(1)? as u32;
                if !(1..=12).contains(&month) || !(1..=5).contains(&week) || weekday > 6 {
                    return None;
                }
                RuleDate::Month { month, week, weekday }
            } else {
                RuleDate::Julian0(self.number(3)?)
            };
            let time = if self.eat(b'/') { self.duration()? } else { 2 * 3600 };
            Some(Rule { date, time })
        }
    }

    /// Parses a POSIX TZ string such as `CET-1CEST,M3.5.0,M10.5.0/3`.
    pub(super) fn parse_posix_tz(text: &str) -> Option<PosixTz> {
        let mut parser = Parser {
            text: text.as_bytes(),
            pos: 0,
        };
        parser.name()?;
        let std = -parser.duration()?;
        if parser.done() {
            return Some(PosixTz { std, dst: None });
        }
        parser.name()?;
        let dst = if parser.done() || parser.peek() == Some(b',') {
            std + 3600
        } else {
            -parser.duration()?
        };
        let (start, end) = if parser.done() {
            // POSIX leaves the default rules to the implementation; glibc uses the US rules.
            (
                Rule {
                    date: RuleDate::Month {
                        month: 3,
                        week: 2,
                        weekday: 0,
                    },
                    time: 7200,
                },
                Rule {
                    date: RuleDate::Month {
                        month: 11,
                        week: 1,
                        weekday: 0,
                    },
                    time: 7200,
                },
            )
        } else {
            if !parser.eat(b',') {
                return None;
            }
            let start = parser.rule()?;
            if !parser.eat(b',') {
                return None;
            }
            let end = parser.rule()?;
            if !parser.done() {
                return None;
            }
            (start, end)
        };
        Some(PosixTz {
            std,
            dst: Some((dst, start, end)),
        })
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum After {
        Fixed(i64),
        Rule(PosixTz),
    }

    impl After {
        fn utc(&self, ts: i64) -> i64 {
            match self {
                After::Fixed(offset) => *offset,
                After::Rule(rule) => rule.offset_at_utc(ts),
            }
        }

        fn local(&self, ts: i64) -> i64 {
            match self {
                After::Fixed(offset) => *offset,
                After::Rule(rule) => rule.offset_at_local(ts),
            }
        }
    }

    /// A parsed TZif zone.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) struct TzData {
        trans_utc: Vec<i64>,
        /// Fold-0 wall time of each transition: `utc + max(offset before, offset after)`.
        trans_wall: Vec<i64>,
        /// UTC offset (seconds) in force after each transition.
        offsets: Vec<i64>,
        before: i64,
        after: After,
    }

    impl TzData {
        /// UTC offset in seconds at the instant `ts` (Unix seconds).
        pub(super) fn offset_at_utc(&self, ts: i64) -> i64 {
            match (self.trans_utc.first(), self.trans_utc.last()) {
                (Some(first), _) if ts < *first => self.before,
                (None, _) => self.after.utc(ts),
                (_, Some(last)) if ts > *last => self.after.utc(ts),
                _ => self.offsets[self.trans_utc.partition_point(|t| *t <= ts) - 1],
            }
        }

        /// UTC offset in seconds of the wall time `ts` (naive seconds since the epoch), `fold=0`.
        pub(super) fn offset_at_local(&self, ts: i64) -> i64 {
            match (self.trans_wall.first(), self.trans_wall.last()) {
                (Some(first), _) if ts < *first => self.before,
                (None, _) => self.after.local(ts),
                (_, Some(last)) if ts > *last => self.after.local(ts),
                _ => self.offsets[self.trans_wall.partition_point(|t| *t <= ts) - 1],
            }
        }

        /// A zone made of a POSIX rule only (no transitions).
        #[cfg(test)]
        pub(super) fn from_posix(rule: PosixTz) -> Self {
            Self {
                trans_utc: Vec::new(),
                trans_wall: Vec::new(),
                offsets: Vec::new(),
                before: rule.std,
                after: After::Rule(rule),
            }
        }
    }

    struct Counts {
        isutcnt: usize,
        isstdcnt: usize,
        leapcnt: usize,
        timecnt: usize,
        typecnt: usize,
        charcnt: usize,
    }

    fn counts(data: &[u8], at: usize) -> Option<Counts> {
        Some(Counts {
            isutcnt: be_u32(data, at + 20)? as usize,
            isstdcnt: be_u32(data, at + 24)? as usize,
            leapcnt: be_u32(data, at + 28)? as usize,
            timecnt: be_u32(data, at + 32)? as usize,
            typecnt: be_u32(data, at + 36)? as usize,
            charcnt: be_u32(data, at + 40)? as usize,
        })
    }

    fn block_len(c: &Counts, time_size: usize) -> usize {
        c.timecnt * time_size
            + c.timecnt
            + c.typecnt * 6
            + c.charcnt
            + c.leapcnt * (time_size + 4)
            + c.isstdcnt
            + c.isutcnt
    }

    pub(super) fn parse_tzif(data: &[u8]) -> Option<TzData> {
        if !data.starts_with(b"TZif") {
            return None;
        }
        let version = *data.get(4)?;
        let v1 = counts(data, 0)?;
        let (header, c, time_size) = if version >= b'2' {
            let second = 44 + block_len(&v1, 4);
            if data.get(second..second + 4)? != b"TZif" {
                return None;
            }
            (second, counts(data, second)?, 8)
        } else {
            (0, v1, 4)
        };
        let mut at = header + 44;
        let mut trans_utc = Vec::with_capacity(c.timecnt);
        for _ in 0..c.timecnt {
            let raw = data.get(at..at + time_size)?;
            trans_utc.push(if time_size == 8 {
                i64::from_be_bytes(raw.try_into().ok()?)
            } else {
                i64::from(i32::from_be_bytes(raw.try_into().ok()?))
            });
            at += time_size;
        }
        let indices = data.get(at..at + c.timecnt)?.to_vec();
        at += c.timecnt;
        let mut types: Vec<(i64, bool)> = Vec::with_capacity(c.typecnt);
        for _ in 0..c.typecnt {
            let raw = data.get(at..at + 6)?;
            types.push((i64::from(i32::from_be_bytes(raw[..4].try_into().ok()?)), raw[4] != 0));
            at += 6;
        }
        if types.is_empty() {
            return None;
        }
        at += c.charcnt + c.leapcnt * (time_size + 4) + c.isstdcnt + c.isutcnt;
        let footer = if time_size == 8 && data.get(at) == Some(&b'\n') {
            let rest = data.get(at + 1..)?;
            let end = rest.iter().position(|byte| *byte == b'\n')?;
            std::str::from_utf8(&rest[..end]).ok().map(str::to_string)
        } else {
            None
        };

        let offsets: Vec<i64> = indices
            .iter()
            .map(|index| types.get(*index as usize).map(|t| t.0))
            .collect::<Option<_>>()?;
        let mut trans_wall = Vec::with_capacity(trans_utc.len());
        for (index, utc) in trans_utc.iter().enumerate() {
            let previous = if index == 0 { types[0].0 } else { offsets[index - 1] };
            trans_wall.push(utc + previous.max(offsets[index]));
        }
        let before = types
            .iter()
            .find(|(_, is_dst)| !is_dst)
            .map(|t| t.0)
            .unwrap_or(types[0].0);
        let after = match footer
            .as_deref()
            .filter(|text| !text.is_empty())
            .and_then(parse_posix_tz)
        {
            Some(rule) => After::Rule(rule),
            None => After::Fixed(offsets.last().copied().unwrap_or(types[0].0)),
        };
        Some(TzData {
            trans_utc,
            trans_wall,
            offsets,
            before,
            after,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    fn utc_micro(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, micro: u32) -> DateTime<Utc> {
        utc(y, mo, d, h, mi, s) + TimeDelta::microseconds(micro as i64)
    }

    fn naive(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, s)
            .unwrap()
    }

    fn uploaded() -> DateTime<Utc> {
        utc(2026, 11, 29, 12, 0, 0)
    }

    fn ms(instant: DateTime<Utc>) -> i64 {
        instant.timestamp_millis()
    }

    #[derive(Default)]
    struct Ev {
        filename: Option<&'static str>,
        zone: Option<&'static str>,
        exif: Option<&'static str>,
        offset: Option<&'static str>,
        subsec: Option<&'static str>,
        gps: Option<DateTime<Utc>>,
        video: Option<DateTime<Utc>>,
        video_offset: Option<i64>,
        sidecar: Option<i64>,
        mediastore: Option<i64>,
        mtime: Option<DateTime<Utc>>,
    }

    fn evidence(ev: Ev) -> CaptureEvidence {
        CaptureEvidence {
            filename: ev.filename.unwrap_or("photo.jpg").into(),
            uploaded_at: uploaded(),
            zone: ev.zone.map(Into::into),
            exif_datetime_original: ev.exif.map(Into::into),
            exif_offset: ev.offset.map(Into::into),
            exif_subsec: ev.subsec.map(Into::into),
            gps_datetime_utc: ev.gps,
            video_creation_utc: ev.video,
            video_offset_min: ev.video_offset,
            sidecar_taken_ms: ev.sidecar,
            mediastore_taken_ms: ev.mediastore,
            file_mtime: ev.mtime,
        }
    }

    use CaptureSource as S;

    fn resolve_cases() -> Vec<(
        &'static str,
        Ev,
        DateTime<Utc>,
        Option<i64>,
        &'static str,
        CaptureSource,
    )> {
        let x = |exif, offset| Ev {
            exif: Some(exif),
            offset: Some(offset),
            ..Default::default()
        };
        vec![
            (
                "exif-offset-plus",
                x("2024:06:15 10:00:00", "+05:00"),
                utc(2024, 6, 15, 5, 0, 0),
                Some(300),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-offset-minus",
                x("2024:06:15 10:00:00", "-03:00"),
                utc(2024, 6, 15, 13, 0, 0),
                Some(-180),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-offset-z",
                x("2024:06:15 10:00:00", "Z"),
                utc(2024, 6, 15, 10, 0, 0),
                Some(0),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-trailing-nul",
                x("2024:06:15 10:00:00\u{0}", "+05:00\u{0} "),
                utc(2024, 6, 15, 5, 0, 0),
                Some(300),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-trailing-spaces",
                x(" 2024:06:15 10:00:00  ", " -05:00 "),
                utc(2024, 6, 15, 15, 0, 0),
                Some(-300),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-subsec-3",
                Ev {
                    subsec: Some("123"),
                    ..x("2024:06:15 10:00:00", "+05:00")
                },
                utc_micro(2024, 6, 15, 5, 0, 0, 123000),
                Some(300),
                "2024-06-15T10:00:00.123000",
                S::ExifOffset,
            ),
            (
                "exif-subsec-1",
                Ev {
                    subsec: Some("5\u{0}"),
                    ..x("2024:06:15 10:00:00", "Z")
                },
                utc_micro(2024, 6, 15, 10, 0, 0, 500000),
                Some(0),
                "2024-06-15T10:00:00.500000",
                S::ExifOffset,
            ),
            (
                "exif-subsec-garbage",
                Ev {
                    subsec: Some("ab"),
                    ..x("2024:06:15 10:00:00", "Z")
                },
                utc(2024, 6, 15, 10, 0, 0),
                Some(0),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-offset-plus-14",
                x("2024:06:15 10:00:00", "+14:00"),
                utc(2024, 6, 14, 20, 0, 0),
                Some(840),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-offset-minus-14",
                x("2024:06:15 10:00:00", "-14:00"),
                utc(2024, 6, 16, 0, 0, 0),
                Some(-840),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-offset-india",
                x("2024:06:15 10:00:00", "+05:30"),
                utc(2024, 6, 15, 4, 30, 0),
                Some(330),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-offset-nepal-compact",
                x("2024:06:15 10:00:00", "+0545"),
                utc(2024, 6, 15, 4, 15, 0),
                Some(345),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-offset-beyond-14-falls-to-zone",
                Ev {
                    zone: Some("America/Bogota"),
                    ..x("2024:06:15 10:00:00", "+14:15")
                },
                utc(2024, 6, 15, 15, 0, 0),
                Some(-300),
                "2024-06-15T10:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-offset-garbage-no-zone",
                x("2024:06:15 10:00:00", "garbage"),
                utc(2024, 6, 15, 10, 0, 0),
                None,
                "2024-06-15T10:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-offset-bad-minutes",
                x("2024:06:15 10:00:00", "+05:75"),
                utc(2024, 6, 15, 10, 0, 0),
                None,
                "2024-06-15T10:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-mediastore-bogota",
                Ev {
                    exif: Some("2024:06:15 10:00:00"),
                    mediastore: Some(ms(utc(2024, 6, 15, 15, 0, 3))),
                    ..Default::default()
                },
                utc(2024, 6, 15, 15, 0, 3),
                Some(-300),
                "2024-06-15T10:00:03.000000",
                S::ExifMediastore,
            ),
            (
                "exif-mediastore-rounds-15",
                Ev {
                    exif: Some("2024:06:15 10:00:00"),
                    mediastore: Some(ms(utc(2024, 6, 15, 4, 37, 0))),
                    ..Default::default()
                },
                utc(2024, 6, 15, 4, 37, 0),
                Some(330),
                "2024-06-15T10:07:00.000000",
                S::ExifMediastore,
            ),
            (
                "exif-mediastore-plus-14-edge",
                Ev {
                    exif: Some("2024:06:15 10:00:00"),
                    mediastore: Some(ms(utc(2024, 6, 14, 20, 0, 0))),
                    ..Default::default()
                },
                utc(2024, 6, 14, 20, 0, 0),
                Some(840),
                "2024-06-15T10:00:00.000000",
                S::ExifMediastore,
            ),
            (
                "exif-mediastore-out-of-range-falls-to-zone",
                Ev {
                    exif: Some("2024:06:15 10:00:00"),
                    mediastore: Some(ms(utc(2024, 6, 14, 19, 0, 0))),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 6, 15, 8, 0, 0),
                Some(120),
                "2024-06-15T10:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-gps",
                Ev {
                    exif: Some("2024:06:15 22:00:00"),
                    gps: Some(utc(2024, 6, 15, 20, 7, 0)),
                    ..Default::default()
                },
                utc(2024, 6, 15, 20, 7, 0),
                Some(120),
                "2024-06-15T22:07:00.000000",
                S::ExifGps,
            ),
            (
                "exif-mediastore-bad-then-gps",
                Ev {
                    exif: Some("2024:06:15 22:00:00"),
                    mediastore: Some(ms(utc(2024, 6, 1, 0, 0, 0))),
                    gps: Some(utc(2024, 6, 16, 1, 0, 0)),
                    ..Default::default()
                },
                utc(2024, 6, 16, 1, 0, 0),
                Some(-180),
                "2024-06-15T22:00:00.000000",
                S::ExifGps,
            ),
            (
                "exif-gps-out-of-range-no-zone",
                Ev {
                    exif: Some("2024:06:15 22:00:00"),
                    gps: Some(utc(2024, 6, 17, 0, 0, 0)),
                    ..Default::default()
                },
                utc(2024, 6, 15, 22, 0, 0),
                None,
                "2024-06-15T22:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-madrid-summer",
                Ev {
                    exif: Some("2024:07:01 12:00:00"),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 7, 1, 10, 0, 0),
                Some(120),
                "2024-07-01T12:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-madrid-winter",
                Ev {
                    exif: Some("2024:01:15 12:00:00"),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 1, 15, 11, 0, 0),
                Some(60),
                "2024-01-15T12:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-madrid-gap",
                Ev {
                    exif: Some("2024:03:31 02:30:00"),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 3, 31, 1, 30, 0),
                Some(60),
                "2024-03-31T02:30:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-madrid-after-spring",
                Ev {
                    exif: Some("2024:03:31 03:00:00"),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 3, 31, 1, 0, 0),
                Some(120),
                "2024-03-31T03:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-madrid-ambiguous",
                Ev {
                    exif: Some("2024:10:27 02:30:00"),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 10, 27, 0, 30, 0),
                Some(120),
                "2024-10-27T02:30:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-ny-gap",
                Ev {
                    exif: Some("2024:03:10 02:30:00"),
                    zone: Some("America/New_York"),
                    ..Default::default()
                },
                utc(2024, 3, 10, 7, 30, 0),
                Some(-300),
                "2024-03-10T02:30:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-ny-after-spring",
                Ev {
                    exif: Some("2024:03:10 03:00:00"),
                    zone: Some("America/New_York"),
                    ..Default::default()
                },
                utc(2024, 3, 10, 7, 0, 0),
                Some(-240),
                "2024-03-10T03:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-ny-ambiguous",
                Ev {
                    exif: Some("2024:11:03 01:30:00"),
                    zone: Some("America/New_York"),
                    ..Default::default()
                },
                utc(2024, 11, 3, 5, 30, 0),
                Some(-240),
                "2024-11-03T01:30:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-ny-after-fall",
                Ev {
                    exif: Some("2024:11:03 02:00:00"),
                    zone: Some("America/New_York"),
                    ..Default::default()
                },
                utc(2024, 11, 3, 7, 0, 0),
                Some(-300),
                "2024-11-03T02:00:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-bogota-evening",
                Ev {
                    exif: Some("2024:06:15 21:30:00"),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                utc(2024, 6, 16, 2, 30, 0),
                Some(-300),
                "2024-06-15T21:30:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-dashes",
                Ev {
                    exif: Some("2024-06-15 21:30:00"),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                utc(2024, 6, 16, 2, 30, 0),
                Some(-300),
                "2024-06-15T21:30:00.000000",
                S::ExifZone,
            ),
            (
                "exif-zone-invalid-zone",
                Ev {
                    exif: Some("2024:06:15 21:30:00"),
                    zone: Some("Mars/Olympus"),
                    ..Default::default()
                },
                utc(2024, 6, 15, 21, 30, 0),
                None,
                "2024-06-15T21:30:00.000000",
                S::ExifZone,
            ),
            (
                "video-tag-offset",
                Ev {
                    video: Some(utc(2024, 6, 16, 2, 30, 0)),
                    video_offset: Some(-300),
                    ..Default::default()
                },
                utc(2024, 6, 16, 2, 30, 0),
                Some(-300),
                "2024-06-15T21:30:00.000000",
                S::VideoTag,
            ),
            (
                "video-utc-zone-madrid",
                Ev {
                    video: Some(utc(2024, 7, 1, 10, 0, 0)),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 7, 1, 10, 0, 0),
                Some(120),
                "2024-07-01T12:00:00.000000",
                S::VideoTag,
            ),
            (
                "video-invalid-offset-uses-zone",
                Ev {
                    video: Some(utc(2024, 1, 15, 17, 0, 0)),
                    video_offset: Some(900),
                    zone: Some("America/New_York"),
                    ..Default::default()
                },
                utc(2024, 1, 15, 17, 0, 0),
                Some(-300),
                "2024-01-15T12:00:00.000000",
                S::VideoTag,
            ),
            (
                "video-no-zone",
                Ev {
                    video: Some(utc(2024, 1, 15, 17, 0, 0)),
                    ..Default::default()
                },
                utc(2024, 1, 15, 17, 0, 0),
                None,
                "2024-01-15T17:00:00.000000",
                S::VideoTag,
            ),
            (
                "video-sentinel-1970",
                Ev {
                    video: Some(utc(1970, 1, 1, 0, 0, 0)),
                    mediastore: Some(ms(utc(2024, 1, 15, 17, 0, 0))),
                    ..Default::default()
                },
                utc(2024, 1, 15, 17, 0, 0),
                None,
                "2024-01-15T17:00:00.000000",
                S::Mediastore,
            ),
            (
                "sidecar-bogota-evening",
                Ev {
                    sidecar: Some(ms(utc(2024, 6, 16, 2, 30, 0))),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                utc(2024, 6, 16, 2, 30, 0),
                Some(-300),
                "2024-06-15T21:30:00.000000",
                S::Sidecar,
            ),
            (
                "sidecar-beats-mediastore-filename-mtime",
                Ev {
                    sidecar: Some(ms(utc(2019, 7, 4, 22, 22, 22))),
                    mediastore: Some(ms(utc(2024, 1, 15, 17, 0, 0))),
                    filename: Some("IMG_20240615_103045.jpg"),
                    mtime: Some(utc(2024, 2, 1, 0, 0, 0)),
                    ..Default::default()
                },
                utc(2019, 7, 4, 22, 22, 22),
                None,
                "2019-07-04T22:22:22.000000",
                S::Sidecar,
            ),
            (
                "exif-offset-beats-sidecar",
                Ev {
                    sidecar: Some(ms(utc(2019, 7, 4, 22, 22, 22))),
                    ..x("2024:06:15 10:00:00", "+05:00")
                },
                utc(2024, 6, 15, 5, 0, 0),
                Some(300),
                "2024-06-15T10:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-gps-beats-sidecar",
                Ev {
                    exif: Some("2024:06:15 10:00:00"),
                    gps: Some(utc(2024, 6, 15, 15, 0, 0)),
                    sidecar: Some(ms(utc(2019, 7, 4, 22, 22, 22))),
                    ..Default::default()
                },
                utc(2024, 6, 15, 15, 0, 0),
                Some(-300),
                "2024-06-15T10:00:00.000000",
                S::ExifGps,
            ),
            (
                "exif-zone-beats-sidecar",
                Ev {
                    exif: Some("2024:06:15 21:30:00"),
                    zone: Some("America/Bogota"),
                    sidecar: Some(ms(utc(2019, 7, 4, 22, 22, 22))),
                    ..Default::default()
                },
                utc(2024, 6, 16, 2, 30, 0),
                Some(-300),
                "2024-06-15T21:30:00.000000",
                S::ExifZone,
            ),
            (
                "video-tag-beats-sidecar",
                Ev {
                    video: Some(utc(2024, 1, 15, 17, 0, 0)),
                    sidecar: Some(ms(utc(2019, 7, 4, 22, 22, 22))),
                    ..Default::default()
                },
                utc(2024, 1, 15, 17, 0, 0),
                None,
                "2024-01-15T17:00:00.000000",
                S::VideoTag,
            ),
            (
                "sidecar-zero-sentinel-falls-to-mediastore",
                Ev {
                    sidecar: Some(0),
                    mediastore: Some(ms(utc(2024, 1, 15, 17, 0, 0))),
                    ..Default::default()
                },
                utc(2024, 1, 15, 17, 0, 0),
                None,
                "2024-01-15T17:00:00.000000",
                S::Mediastore,
            ),
            (
                "sidecar-future-falls-to-filename",
                Ev {
                    sidecar: Some(ms(uploaded() + TimeDelta::days(3))),
                    filename: Some("IMG_20240615_103045.jpg"),
                    ..Default::default()
                },
                utc(2024, 6, 15, 10, 30, 45),
                None,
                "2024-06-15T10:30:45.000000",
                S::Filename,
            ),
            (
                "sidecar-before-1990-falls-to-upload",
                Ev {
                    sidecar: Some(ms(utc(1985, 1, 1, 0, 0, 0))),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "sidecar-out-of-range-falls-to-upload",
                Ev {
                    sidecar: Some(i64::MAX),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "mediastore-ny-winter",
                Ev {
                    mediastore: Some(ms(utc(2024, 1, 15, 17, 0, 0))),
                    zone: Some("America/New_York"),
                    ..Default::default()
                },
                utc(2024, 1, 15, 17, 0, 0),
                Some(-300),
                "2024-01-15T12:00:00.000000",
                S::Mediastore,
            ),
            (
                "mediastore-bogota-evening",
                Ev {
                    mediastore: Some(ms(utc(2024, 6, 16, 2, 30, 0))),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                utc(2024, 6, 16, 2, 30, 0),
                Some(-300),
                "2024-06-15T21:30:00.000000",
                S::Mediastore,
            ),
            (
                "mediastore-ms-precision",
                Ev {
                    mediastore: Some(ms(utc(2024, 1, 15, 17, 0, 0)) + 250),
                    ..Default::default()
                },
                utc_micro(2024, 1, 15, 17, 0, 0, 250000),
                None,
                "2024-01-15T17:00:00.250000",
                S::Mediastore,
            ),
            (
                "mediastore-zero-sentinel",
                Ev {
                    mediastore: Some(0),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "mediastore-future-falls-to-filename",
                Ev {
                    mediastore: Some(ms(uploaded() + TimeDelta::days(3))),
                    filename: Some("IMG_20240615_103045.jpg"),
                    ..Default::default()
                },
                utc(2024, 6, 15, 10, 30, 45),
                None,
                "2024-06-15T10:30:45.000000",
                S::Filename,
            ),
            (
                "exif-all-zero",
                Ev {
                    exif: Some("0000:00:00 00:00:00"),
                    mediastore: Some(ms(utc(2024, 1, 15, 17, 0, 0))),
                    ..Default::default()
                },
                utc(2024, 1, 15, 17, 0, 0),
                None,
                "2024-01-15T17:00:00.000000",
                S::Mediastore,
            ),
            (
                "exif-before-1990",
                Ev {
                    filename: Some("IMG_20240101_101010.jpg"),
                    ..x("1985:01:01 00:00:00", "+01:00")
                },
                utc(2024, 1, 1, 10, 10, 10),
                None,
                "2024-01-01T10:10:10.000000",
                S::Filename,
            ),
            (
                "exif-blank",
                Ev {
                    exif: Some("    :  :     :  :  "),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "exif-future",
                x("2027:06:01 10:00:00", "Z"),
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "exif-within-one-day",
                x("2026:11:30 11:00:00", "Z"),
                utc(2026, 11, 30, 11, 0, 0),
                Some(0),
                "2026-11-30T11:00:00.000000",
                S::ExifOffset,
            ),
            (
                "exif-invalid-date",
                Ev {
                    exif: Some("2024:02:30 10:00:00"),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                uploaded(),
                Some(-300),
                "2026-11-29T07:00:00.000000",
                S::Upload,
            ),
            (
                "filename-pxl-utc",
                Ev {
                    filename: Some("PXL_20240615_023045123.jpg"),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                utc_micro(2024, 6, 15, 2, 30, 45, 123000),
                Some(-300),
                "2024-06-14T21:30:45.123000",
                S::Filename,
            ),
            (
                "filename-pxl-mp",
                Ev {
                    filename: Some("PXL_20240615_023045123.MP.jpg"),
                    ..Default::default()
                },
                utc_micro(2024, 6, 15, 2, 30, 45, 123000),
                None,
                "2024-06-15T02:30:45.123000",
                S::Filename,
            ),
            (
                "filename-img-madrid",
                Ev {
                    filename: Some("IMG_20240615_103045.jpg"),
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                utc(2024, 6, 15, 8, 30, 45),
                Some(120),
                "2024-06-15T10:30:45.000000",
                S::Filename,
            ),
            (
                "filename-whatsapp-noon",
                Ev {
                    filename: Some("IMG-20240615-WA0003.jpg"),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                utc(2024, 6, 15, 17, 0, 0),
                Some(-300),
                "2024-06-15T12:00:00.000000",
                S::Filename,
            ),
            (
                "filename-before-1990",
                Ev {
                    filename: Some("IMG_19800101_101010.jpg"),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "filename-future",
                Ev {
                    filename: Some("IMG_20300101_101010.jpg"),
                    mtime: Some(utc(2024, 1, 1, 0, 0, 0)),
                    ..Default::default()
                },
                utc(2024, 1, 1, 0, 0, 0),
                None,
                "2024-01-01T00:00:00.000000",
                S::FileMtime,
            ),
            (
                "mtime-accepted",
                Ev {
                    mtime: Some(uploaded() - TimeDelta::days(1)),
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                uploaded() - TimeDelta::days(1),
                Some(-300),
                "2026-11-28T07:00:00.000000",
                S::FileMtime,
            ),
            (
                "mtime-fresh-copy",
                Ev {
                    mtime: Some(uploaded() - TimeDelta::seconds(30)),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "mtime-exactly-60s",
                Ev {
                    mtime: Some(uploaded() - TimeDelta::seconds(60)),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "mtime-61s",
                Ev {
                    mtime: Some(uploaded() - TimeDelta::seconds(61)),
                    ..Default::default()
                },
                uploaded() - TimeDelta::seconds(61),
                None,
                "2026-11-29T11:58:59.000000",
                S::FileMtime,
            ),
            (
                "mtime-future",
                Ev {
                    mtime: Some(uploaded() + TimeDelta::days(5)),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "mtime-before-1990",
                Ev {
                    mtime: Some(utc(1980, 1, 1, 0, 0, 0)),
                    ..Default::default()
                },
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "upload-bogota",
                Ev {
                    zone: Some("America/Bogota"),
                    ..Default::default()
                },
                uploaded(),
                Some(-300),
                "2026-11-29T07:00:00.000000",
                S::Upload,
            ),
            (
                "upload-no-zone",
                Ev::default(),
                uploaded(),
                None,
                "2026-11-29T12:00:00.000000",
                S::Upload,
            ),
            (
                "upload-madrid-winter",
                Ev {
                    zone: Some("Europe/Madrid"),
                    ..Default::default()
                },
                uploaded(),
                Some(60),
                "2026-11-29T13:00:00.000000",
                S::Upload,
            ),
        ]
    }

    #[test]
    fn resolve_capture_time_cases() {
        for (id, ev, taken_at, offset_min, taken_local, source) in resolve_cases() {
            let result = resolve_capture_time(&evidence(ev));
            assert_eq!(
                result,
                CaptureTime {
                    taken_at,
                    offset_min,
                    taken_local: taken_local.into(),
                    source
                },
                "{id}"
            );
            assert_eq!(result.taken_local.len(), 26, "{id}");
            let local = parse_iso_datetime(&result.taken_local).unwrap();
            assert_eq!(
                local,
                result.taken_at.naive_utc() + TimeDelta::minutes(result.offset_min.unwrap_or(0)),
                "{id}"
            );
        }
    }

    #[test]
    fn bogota_evening_photo_keeps_its_local_day() {
        let mut evidence = CaptureEvidence::new("IMG_20240615_213000.jpg", uploaded());
        evidence.zone = Some("America/Bogota".into());
        evidence.exif_datetime_original = Some("2024:06:15 21:30:00".into());
        let result = resolve_capture_time(&evidence);
        assert_eq!(
            result.taken_at.date_naive(),
            NaiveDate::from_ymd_opt(2024, 6, 16).unwrap()
        );
        assert_eq!(result.local_date(), NaiveDate::from_ymd_opt(2024, 6, 15));
    }

    fn filename_cases() -> Vec<(&'static str, NaiveDateTime, bool, bool)> {
        let plain = naive(2024, 6, 15, 10, 30, 45);
        let pxl = plain.with_nanosecond(123_000_000).unwrap();
        let noon = naive(2024, 6, 15, 12, 0, 0);
        vec![
            ("IMG_20240615_103045.jpg", plain, false, false),
            ("VID_20240615_103045.mp4", plain, false, false),
            ("IMG_20240615_103045~2.jpg", plain, false, false),
            ("IMG_20240615_103045(1).jpg", plain, false, false),
            ("IMG_20240615_103045 (1).jpg", plain, false, false),
            ("IMG_20240615_103045_edited.jpg", plain, false, false),
            ("IMG_20240615_103045_1.jpg", plain, false, false),
            ("img_20240615_103045.JPG", plain, false, false),
            ("DCIM/Camera/IMG_20240615_103045.jpg", plain, false, false),
            ("C:\\Fotos\\IMG_20240615_103045.jpg", plain, false, false),
            ("PANO_20240615_103045.jpg", plain, false, false),
            ("MVIMG_20240615_103045.jpg", plain, false, false),
            ("BURST_20240615_103045.jpg", plain, false, false),
            ("00000IMG_00000_BURST20240615103045_COVER.jpg", plain, false, false),
            ("PXL_20240615_103045123.jpg", pxl, true, false),
            ("PXL_20240615_103045123.MP.jpg", pxl, true, false),
            ("PXL_20240615_103045123~2.jpg", pxl, true, false),
            ("PXL_20240615_103045123.NIGHT.jpg", pxl, true, false),
            ("PXL_20240615_103045123_edited.jpg", pxl, true, false),
            ("20240615_103045.jpg", plain, false, false),
            ("20240615_103045(0).jpg", plain, false, false),
            ("20240615_103045~3.mp4", plain, false, false),
            ("Screenshot_20240615-103045.png", plain, false, false),
            ("Screenshot_20240615-103045_Chrome.png", plain, false, false),
            ("Screenshot_20240615_103045.png", plain, false, false),
            ("Screenshot_2024-06-15-10-30-45.png", plain, false, false),
            (
                "Screenshot_2024-06-15-10-30-45-123_com.whatsapp.jpg",
                plain,
                false,
                false,
            ),
            ("IMG-20240615-WA0003.jpg", noon, false, true),
            ("VID-20240615-WA0003.mp4", noon, false, true),
            ("IMG-20240615-WA0003~2.jpg", noon, false, true),
            ("IMG-20240615-WA0003(1).jpg", noon, false, true),
            ("signal-2024-06-15-103045.jpg", plain, false, false),
            ("signal-2024-06-15-10-30-45-123.jpg", plain, false, false),
            ("signal-2024-06-15-103045_001.jpg", plain, false, false),
        ]
    }

    #[test]
    fn parse_filename_datetime_cases() {
        for (filename, value, is_utc, date_only) in filename_cases() {
            assert_eq!(
                parse_filename_datetime(filename),
                Some(FilenameDate {
                    value,
                    is_utc,
                    date_only
                }),
                "{filename}"
            );
        }
    }

    #[test]
    fn parse_filename_datetime_rejects() {
        for filename in [
            "holiday.jpg",
            "DSC_0001.JPG",
            "IMG_2024061_103045.jpg",
            "IMG_20240615_1030451.jpg",
            "IMG_20241315_103045.jpg",
            "IMG_20240230_103045.jpg",
            "IMG_20240615_253045.jpg",
            "PXL_20240615_103045.jpg",
            "IMG-20240615-0003.jpg",
            "Screenshot_2024-06-15.png",
            "my_IMG_20240615_103045.jpg",
            "",
        ] {
            assert_eq!(parse_filename_datetime(filename), None, "{filename}");
        }
    }

    #[test]
    fn capture_source_rank_and_estimated() {
        let ranks: Vec<i64> = CaptureSource::ALL.iter().map(|source| source.rank()).collect();
        assert_eq!(ranks, (0..11).collect::<Vec<_>>());
        assert!(S::User.rank() == 0 && S::Upload.rank() == 10);
        assert!(S::VideoTag.rank() < S::Sidecar.rank() && S::Sidecar.rank() < S::Mediastore.rank());
        assert!(S::ExifOffset.rank() < S::ExifMediastore.rank());
        assert!(S::ExifMediastore.rank() < S::ExifGps.rank() && S::ExifGps.rank() < S::ExifZone.rank());
        let estimated: Vec<CaptureSource> = CaptureSource::ALL.iter().copied().filter(|s| s.estimated()).collect();
        assert_eq!(estimated, vec![S::Filename, S::FileMtime, S::Upload]);
    }

    #[test]
    fn format_taken_local_cases() {
        assert_eq!(
            format_taken_local(naive(2024, 6, 15, 10, 30, 45)),
            "2024-06-15T10:30:45.000000"
        );
        let micro = NaiveDate::from_ymd_opt(2024, 6, 15)
            .unwrap()
            .and_hms_micro_opt(10, 30, 45, 7)
            .unwrap();
        assert_eq!(format_taken_local(micro), "2024-06-15T10:30:45.000007");
        assert_eq!(
            format_taken_local(naive(999, 1, 2, 3, 4, 5)),
            "0999-01-02T03:04:05.000000"
        );
    }

    #[test]
    fn user_capture_time_cases() {
        let local = naive(2024, 6, 15, 21, 30, 0);
        for (offset, taken_at) in [
            (Some(-300), utc(2024, 6, 16, 2, 30, 0)),
            (Some(840), utc(2024, 6, 15, 7, 30, 0)),
            (Some(-840), utc(2024, 6, 16, 11, 30, 0)),
            (None, utc(2024, 6, 15, 21, 30, 0)),
        ] {
            let result = user_capture_time(local, offset).unwrap();
            assert_eq!(
                result,
                CaptureTime {
                    taken_at,
                    offset_min: offset,
                    taken_local: format_taken_local(local),
                    source: S::User
                }
            );
            assert_eq!(result.local_date(), NaiveDate::from_ymd_opt(2024, 6, 15));
        }
        for offset in [841, -841, 24 * 60] {
            assert!(user_capture_time(local, Some(offset)).is_err());
        }
    }

    #[test]
    fn shift_capture_time_across_midnight() {
        let mut evidence = CaptureEvidence::new("a.jpg", uploaded());
        evidence.exif_datetime_original = Some("2024:06:15 21:30:00".into());
        evidence.exif_offset = Some("-05:00".into());
        let current = resolve_capture_time(&evidence);
        for (delta, taken_local, taken_at) in [
            (
                TimeDelta::hours(3),
                "2024-06-16T00:30:00.000000",
                utc(2024, 6, 16, 5, 30, 0),
            ),
            (
                TimeDelta::hours(-22),
                "2024-06-14T23:30:00.000000",
                utc(2024, 6, 15, 4, 30, 0),
            ),
            (
                TimeDelta::days(365),
                "2025-06-15T21:30:00.000000",
                utc(2025, 6, 16, 2, 30, 0),
            ),
            (
                TimeDelta::zero(),
                "2024-06-15T21:30:00.000000",
                utc(2024, 6, 16, 2, 30, 0),
            ),
        ] {
            assert_eq!(
                shift_capture_time(&current, delta).unwrap(),
                CaptureTime {
                    taken_at,
                    offset_min: Some(-300),
                    taken_local: taken_local.into(),
                    source: S::User
                }
            );
        }
    }

    #[test]
    fn shift_without_offset_keeps_local_equal_to_utc() {
        let current = user_capture_time(naive(2024, 12, 31, 23, 0, 0), None).unwrap();
        let shifted = shift_capture_time(&current, TimeDelta::hours(2)).unwrap();
        assert_eq!(shifted.taken_local, "2025-01-01T01:00:00.000000");
        assert_eq!(shifted.taken_at, utc(2025, 1, 1, 1, 0, 0));
        assert_eq!(shifted.offset_min, None);
        assert_eq!(shifted.local_date(), NaiveDate::from_ymd_opt(2025, 1, 1));
    }

    #[test]
    fn iso_parsing() {
        assert_eq!(
            parse_iso_datetime("2026-05-12T18:30:45"),
            Some(naive(2026, 5, 12, 18, 30, 45))
        );
        assert_eq!(parse_iso_datetime("2026-05-12"), Some(naive(2026, 5, 12, 0, 0, 0)));
        assert_eq!(
            parse_iso_datetime("2026-05-12T18:30"),
            Some(naive(2026, 5, 12, 18, 30, 0))
        );
        assert_eq!(parse_iso_datetime("2026-13-12T18:30"), None);
        assert_eq!(parse_iso_datetime("nope"), None);
    }

    #[test]
    fn posix_rules_follow_zoneinfo_fold_zero() {
        let madrid = tz::TzData::from_posix(tz::parse_posix_tz("CET-1CEST,M3.5.0,M10.5.0/3").unwrap());
        let local = |value: NaiveDateTime| madrid.offset_at_local(value.and_utc().timestamp()) / 60;
        let instant = |value: DateTime<Utc>| madrid.offset_at_utc(value.timestamp()) / 60;
        assert_eq!(local(naive(2024, 7, 1, 12, 0, 0)), 120);
        assert_eq!(local(naive(2024, 1, 15, 12, 0, 0)), 60);
        assert_eq!(local(naive(2024, 3, 31, 2, 30, 0)), 60);
        assert_eq!(local(naive(2024, 3, 31, 3, 0, 0)), 120);
        assert_eq!(local(naive(2024, 10, 27, 2, 30, 0)), 120);
        assert_eq!(local(naive(2024, 10, 27, 3, 0, 0)), 60);
        assert_eq!(instant(utc(2024, 3, 31, 0, 59, 59)), 60);
        assert_eq!(instant(utc(2024, 3, 31, 1, 0, 0)), 120);
        assert_eq!(instant(utc(2024, 10, 27, 0, 59, 59)), 120);
        assert_eq!(instant(utc(2024, 10, 27, 1, 0, 0)), 60);
        let bogota = tz::parse_posix_tz("<-05>5").unwrap();
        assert_eq!(
            bogota,
            tz::PosixTz {
                std: -5 * 3600,
                dst: None
            }
        );
        assert!(tz::parse_posix_tz("").is_none());
    }

    #[test]
    fn invalid_zone_keys_are_rejected() {
        assert!(tz::load("../../etc/passwd").is_none());
        assert!(tz::load("/etc/localtime").is_none());
        assert!(tz::load("Mars/Olympus").is_none());
    }

    #[test]
    #[cfg(windows)]
    fn every_bundled_zone_resolves_on_windows() {
        for name in jiff_tzdb::available() {
            assert!(is_known_zone(name), "{name}");
        }
        // Windows still reports some zones by their older names.
        for (name, january, july) in [
            ("Asia/Calcutta", 330, 330),
            ("Europe/Kiev", 120, 180),
            ("America/Buenos_Aires", -180, -180),
            ("Etc/UTC", 0, 0),
        ] {
            let zone = tz::load(name);
            let offset = |instant| zone_offset_at(zone.as_deref(), instant);
            assert_eq!(offset(utc(2024, 1, 15, 12, 0, 0)), Some(january), "{name}");
            assert_eq!(offset(utc(2024, 7, 15, 12, 0, 0)), Some(july), "{name}");
        }
        assert!(!is_known_zone("Mars/Olympus"));
    }
}
