//! Port of `bento/adapters/media/video_tags.py`: video capture time, duration, rotation, and display size.
//!
//! Desktop/Docker read them with ffprobe (`format.tags`: QuickTime `com.apple.quicktime.creationdate`, an ISO date
//! with the local offset, then `creation_time`, UTC; stream `duration`, rotation side data or the legacy `rotate`
//! tag, width/height). ffprobe may be missing: the reader then returns `None` and capture time falls back to other
//! evidence. On Android `BridgeMediaMetadataReader` implements the same `VideoTagReaderPort`.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value};

pub const FFPROBE_TIMEOUT_S: f64 = 15.0;
static OFFSET: Lazy<Regex> = Lazy::new(|| Regex::new(r"([+-])(\d{2}):?(\d{2})$").expect("valid regex"));

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VideoTags {
    /// Aware UTC.
    pub creation_utc: Option<DateTime<Utc>>,
    /// When the tag carried the local offset.
    pub offset_min: Option<i64>,
    pub duration_ms: Option<i64>,
    /// Display size (rotation applied).
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub rotation: i64,
}

#[async_trait::async_trait]
pub trait VideoTagReaderPort: Send + Sync {
    async fn read_video_tags(&self, path: &Path) -> Option<VideoTags>;
}

#[derive(Debug, Clone)]
pub struct FfprobeVideoTagReader {
    timeout_s: f64,
}

impl Default for FfprobeVideoTagReader {
    fn default() -> Self {
        Self::new(FFPROBE_TIMEOUT_S)
    }
}

impl FfprobeVideoTagReader {
    pub fn new(timeout_s: f64) -> Self {
        Self { timeout_s }
    }

    fn read(timeout_s: f64, path: &Path) -> Option<VideoTags> {
        let ffprobe = super::tool_path("ffprobe")?;
        let mut command = Command::new(ffprobe);
        command
            .args(["-v", "quiet", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path);
        super::harden_command(&mut command);
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            command.current_dir(parent);
        }
        let completed = super::run_with_timeout(command, Duration::from_secs_f64(timeout_s)).ok()??;
        if completed.returncode != 0 {
            return None;
        }
        match serde_json::from_str::<Value>(&completed.stdout) {
            Ok(Value::Object(data)) => Some(parse_ffprobe(&data)),
            _ => None,
        }
    }
}

#[async_trait::async_trait]
impl VideoTagReaderPort for FfprobeVideoTagReader {
    async fn read_video_tags(&self, path: &Path) -> Option<VideoTags> {
        let timeout_s = self.timeout_s;
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || Self::read(timeout_s, &path))
            .await
            .ok()
            .flatten()
    }
}

/// `VideoTags` from `ffprobe -print_format json -show_format -show_streams` output.
pub fn parse_ffprobe(data: &Map<String, Value>) -> VideoTags {
    let empty = Map::new();
    let format = data.get("format").and_then(Value::as_object).unwrap_or(&empty);
    let streams: Vec<&Map<String, Value>> = match data.get("streams") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    };
    let video = streams
        .iter()
        .copied()
        .find(|stream| stream.get("codec_type").and_then(Value::as_str) == Some("video"));
    let format_tags = tags(format);
    let stream_tags = video.map(tags).unwrap_or_default();

    let mut creation_utc = None;
    let mut offset_min = None;
    if let Some(apple) = format_tags
        .get("com.apple.quicktime.creationdate")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        (creation_utc, offset_min) = parse_tag_datetime(apple, false);
    }
    if creation_utc.is_none() {
        let candidates = [format_tags.get("creation_time"), stream_tags.get("creation_time")];
        for raw in candidates.into_iter().flatten().filter_map(Value::as_str) {
            if raw.is_empty() {
                continue;
            }
            creation_utc = parse_tag_datetime(raw, true).0;
            offset_min = None;
            if creation_utc.is_some() {
                break;
            }
        }
    }

    let mut duration_s = video.and_then(|stream| float(stream.get("duration")));
    if duration_s.is_none() {
        duration_s = float(format.get("duration"));
    }
    let duration_ms = duration_s
        .filter(|seconds| *seconds > 0.0 && seconds.is_finite())
        .map(|seconds| (seconds * 1000.0).round_ties_even() as i64);

    let rotation = video.map(rotation_of).unwrap_or(0);
    let mut width = video.and_then(|stream| positive_int(stream.get("width")));
    let mut height = video.and_then(|stream| positive_int(stream.get("height")));
    if rotation == 90 || rotation == 270 {
        std::mem::swap(&mut width, &mut height);
    }
    VideoTags {
        creation_utc,
        offset_min,
        duration_ms,
        width,
        height,
        rotation,
    }
}

/// ISO date of a video tag -> (aware UTC instant, offset minutes when the text carried one).
pub fn parse_tag_datetime(raw: &str, assume_utc: bool) -> (Option<DateTime<Utc>>, Option<i64>) {
    let stripped = raw.trim();
    if stripped.is_empty() {
        return (None, None);
    }
    let mut text = stripped.to_string();
    if let Some(prefix) = text.strip_suffix('Z') {
        text = format!("{prefix}+00:00");
    }
    let mut offset_min = None;
    if let Some(captures) = OFFSET.captures(&text) {
        let start = captures.get(0).map_or(0, |m| m.start());
        if start > 10 && matches!(text.as_bytes().get(10), Some(b'T' | b' ')) {
            let sign = &captures[1];
            let hours: i64 = captures[2].parse().unwrap_or(0);
            let minutes: i64 = captures[3].parse().unwrap_or(0);
            offset_min = Some((hours * 60 + minutes) * if sign == "-" { -1 } else { 1 });
            text = format!("{}{}{}:{}", &text[..start], sign, &captures[2], &captures[3]);
        }
    }
    let value = match fromisoformat(&text) {
        Some(value) => value,
        None => return (None, None),
    };
    let instant = match value {
        IsoValue::Aware(value) => value.with_timezone(&Utc),
        IsoValue::Naive(value) => {
            if !assume_utc {
                return (None, None);
            }
            Utc.from_utc_datetime(&value)
        }
    };
    if stripped.ends_with('Z') || assume_utc {
        offset_min = None;
    }
    (Some(instant), offset_min)
}

enum IsoValue {
    Aware(DateTime<FixedOffset>),
    Naive(NaiveDateTime),
}

/// The subset of `datetime.fromisoformat` video tags use: `YYYY-MM-DD[(T| )HH:MM[:SS[.ffffff]]][±HH:MM]`.
fn fromisoformat(text: &str) -> Option<IsoValue> {
    const AWARE: [&str; 4] = [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%d %H:%M%:z",
    ];
    const NAIVE: [&str; 4] = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ];
    for pattern in AWARE {
        if let Ok(value) = DateTime::parse_from_str(text, pattern) {
            return Some(IsoValue::Aware(value));
        }
    }
    for pattern in NAIVE {
        if let Ok(value) = NaiveDateTime::parse_from_str(text, pattern) {
            return Some(IsoValue::Naive(value));
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(IsoValue::Naive)
}

fn tags(entry: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(Value::Object(tags)) = entry.get("tags") {
        for (key, value) in tags {
            if value.is_string() {
                out.insert(key.to_lowercase(), value.clone());
            }
        }
    }
    out
}

fn rotation_of(stream: &Map<String, Value>) -> i64 {
    let mut degrees = None;
    if let Some(Value::Array(side_data_list)) = stream.get("side_data_list") {
        for side_data in side_data_list {
            if let Some(side_data) = side_data.as_object().filter(|data| data.contains_key("rotation")) {
                degrees = float(side_data.get("rotation"));
                break;
            }
        }
    }
    if degrees.is_none() {
        degrees = float(tags(stream).get("rotate"));
    }
    match degrees {
        Some(value) if value.is_finite() => {
            let rounded = value.round_ties_even() as i64;
            if rounded.rem_euclid(90) == 0 {
                rounded.rem_euclid(360)
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// Python's `float(value)` for JSON values; bools are rejected.
fn float(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn positive_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) if number.is_i64() || number.is_u64() => number.as_i64().filter(|value| *value > 0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn quicktime_creationdate_keeps_the_local_offset() {
        let tags = parse_ffprobe(&object(json!({
            "format": {
                "duration": "12.480000",
                "tags": {
                    "com.apple.quicktime.creationdate": "2024-03-05T10:11:12-0500",
                    "creation_time": "2024-03-05T15:11:13.000000Z",
                },
            },
            "streams": [
                {"codec_type": "audio", "duration": "99"},
                {
                    "codec_type": "video",
                    "width": 1920,
                    "height": 1080,
                    "duration": "12.400000",
                    "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}],
                },
            ],
        })));
        assert_eq!(
            tags.creation_utc,
            Some(Utc.with_ymd_and_hms(2024, 3, 5, 15, 11, 12).unwrap())
        );
        assert_eq!(tags.offset_min, Some(-300));
        assert_eq!(
            (tags.width, tags.height, tags.rotation, tags.duration_ms),
            (Some(1080), Some(1920), 270, Some(12400))
        );
    }

    #[test]
    fn creation_time_is_utc_without_offset_and_legacy_rotate_tag() {
        let tags = parse_ffprobe(&object(json!({
            "format": {"duration": "3.5", "tags": {"creation_time": "2023-07-01T08:00:00.000000Z"}},
            "streams": [{"codec_type": "video", "width": 640, "height": 480, "tags": {"rotate": "180"}}],
        })));
        assert_eq!(
            tags.creation_utc,
            Some(Utc.with_ymd_and_hms(2023, 7, 1, 8, 0, 0).unwrap())
        );
        assert_eq!(tags.offset_min, None);
        assert_eq!(
            (tags.width, tags.height, tags.rotation, tags.duration_ms),
            (Some(640), Some(480), 180, Some(3500))
        );
    }

    #[test]
    fn missing_or_garbage_tags() {
        let tags = parse_ffprobe(&object(
            json!({"format": {"tags": {"creation_time": "nonsense"}}, "streams": []}),
        ));
        assert!(tags.creation_utc.is_none() && tags.duration_ms.is_none() && tags.width.is_none());
        assert_eq!(parse_tag_datetime("2024-03-05T10:11:12", false), (None, None));
        assert_eq!(
            parse_tag_datetime("2024-03-05 10:11:12+05:30", false),
            (Some(Utc.with_ymd_and_hms(2024, 3, 5, 4, 41, 12).unwrap()), Some(330))
        );
    }
}
