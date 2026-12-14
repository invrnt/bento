//! Desktop/CLI `VideoTranscoderPort`: `ffmpeg` from `PATH` writes the 720p H.264/AAC playback copy
//! (`docs/architecture/video-playback-copies.md` §2–3).
//!
//! The encoder is `libx264`, else `h264_videotoolbox` (macOS), else `h264_mf` (Windows); without one, without
//! ffmpeg, for an HDR source or a `content://` source the transcoder fails with `transcode_unsupported`. ffmpeg
//! applies the source rotation to the pixels (autorotate) and writes an identity display matrix; the output is
//! probed again and a copy that still carries a rotation is rejected. Errors never carry the source or output path.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::playback::{PlaybackSpec, TRANSCODE_UNSUPPORTED, transcode_timeout};
use bento_ports::playback::{PlaybackSource, TranscodeOutcome, VideoTranscoderPort};

use super::video_tags::parse_ffprobe;
use super::{CompletedProcess, format_g, harden_command, run_with_timeout, tool_path};

/// Error code of a failed attempt (retried up to `MAX_ATTEMPTS`); the message never carries a path.
pub const TRANSCODE_FAILED: &str = "transcode_failed";
const PROBE_TIMEOUT_S: f64 = 30.0;
const ENCODERS_TIMEOUT_S: f64 = 15.0;
/// PQ and HLG: HDR transfers this transcoder does not tone-map.
const HDR_TRANSFERS: [&str; 2] = ["smpte2084", "arib-std-b67"];
/// Sources up to this much over `max_fps` (variable frame rate averages such as 30.02) keep their rate.
const FPS_TOLERANCE: f64 = 0.5;

fn unsupported(message: &str) -> DomainError {
    DomainError::simple(TRANSCODE_UNSUPPORTED, message)
}

fn failed(message: impl Into<String>) -> DomainError {
    DomainError::simple(TRANSCODE_FAILED, message)
}

/// The H.264 encoders this transcoder knows, in order of preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Encoder {
    Libx264,
    VideoToolbox,
    MediaFoundation,
}

impl H264Encoder {
    pub const PREFERENCE: [H264Encoder; 3] = [Self::Libx264, Self::VideoToolbox, Self::MediaFoundation];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Libx264 => "libx264",
            Self::VideoToolbox => "h264_videotoolbox",
            Self::MediaFoundation => "h264_mf",
        }
    }
}

/// The preferred H.264 encoder listed by `ffmpeg -hide_banner -encoders` (lines `" V....D libx264  …"`).
pub fn pick_encoder(encoders_output: &str) -> Option<H264Encoder> {
    let video_encoders: Vec<&str> = encoders_output
        .lines()
        .filter_map(|line| {
            let mut tokens = line.split_whitespace();
            let flags = tokens.next()?;
            let name = tokens.next()?;
            (flags.starts_with('V') && flags.len() > 1).then_some(name)
        })
        .collect();
    H264Encoder::PREFERENCE
        .into_iter()
        .find(|encoder| video_encoders.contains(&encoder.name()))
}

/// The source's first audio stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProbe {
    pub codec: String,
    pub bit_rate: Option<i64>,
}

/// What the transcoder needs to know about a video (`ffprobe -show_format -show_streams`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VideoProbe {
    pub has_video: bool,
    pub duration_ms: Option<i64>,
    /// Display size: rotation applied.
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Degrees (0, 90, 180, 270) from the display matrix or the legacy `rotate` tag.
    pub rotation: i64,
    pub fps: Option<f64>,
    pub hdr: bool,
    pub audio: Option<AudioProbe>,
}

/// `VideoProbe` from `ffprobe -print_format json -show_format -show_streams` output.
pub fn parse_probe(data: &Map<String, Value>) -> VideoProbe {
    let tags = parse_ffprobe(data);
    let streams: Vec<&Map<String, Value>> = match data.get("streams") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    };
    let of_type = |kind: &str| {
        streams
            .iter()
            .copied()
            .find(|stream| stream.get("codec_type").and_then(Value::as_str) == Some(kind))
    };
    let video = of_type("video");
    let fps = video
        .and_then(|stream| frame_rate(stream.get("avg_frame_rate")).or_else(|| frame_rate(stream.get("r_frame_rate"))));
    let hdr = video
        .and_then(|stream| stream.get("color_transfer"))
        .and_then(Value::as_str)
        .is_some_and(|transfer| HDR_TRANSFERS.contains(&transfer));
    let audio = of_type("audio").map(|stream| AudioProbe {
        codec: stream
            .get("codec_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase(),
        bit_rate: integer(stream.get("bit_rate")).filter(|rate| *rate > 0),
    });
    VideoProbe {
        has_video: video.is_some(),
        duration_ms: tags.duration_ms,
        width: tags.width,
        height: tags.height,
        rotation: tags.rotation,
        fps,
        hdr,
        audio,
    }
}

/// `"30000/1001"` (or a plain number) as frames per second; `"0/0"` is unknown.
fn frame_rate(value: Option<&Value>) -> Option<f64> {
    let rate = match value? {
        Value::String(text) => match text.split_once('/') {
            Some((num, den)) => {
                let num: f64 = num.trim().parse().ok()?;
                let den: f64 = den.trim().parse().ok()?;
                if den == 0.0 {
                    return None;
                }
                num / den
            }
            None => text.trim().parse().ok()?,
        },
        Value::Number(number) => number.as_f64()?,
        _ => return None,
    };
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

fn integer(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// `scale` (short side `min(spec, source)`, even, never upscaled) then `fps` when the source is faster than the cap.
pub fn video_filters(probe: &VideoProbe, spec: &PlaybackSpec) -> String {
    let scale = match (probe.width, probe.height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            let target = (spec.short_side.min(width.min(height)) & !1).max(2);
            if width <= height {
                format!("scale={target}:-2")
            } else {
                format!("scale=-2:{target}")
            }
        }
        _ => {
            let side = spec.short_side;
            format!("scale='if(lte(iw,ih),trunc(min({side},iw)/2)*2,-2)':'if(lte(iw,ih),-2,trunc(min({side},ih)/2)*2)'")
        }
    };
    match probe.fps {
        Some(fps) if fps > spec.max_fps as f64 + FPS_TOLERANCE => format!("{scale},fps={}", spec.max_fps),
        _ => scale,
    }
}

fn kbps(bits_per_second: i64) -> String {
    format!("{}k", (bits_per_second / 1000).max(1))
}

/// The ffmpeg command line (after the executable) that writes the playback copy of `source` to `output`.
pub fn ffmpeg_args(
    source: &Path,
    output: &Path,
    probe: &VideoProbe,
    encoder: H264Encoder,
    spec: &PlaybackSpec,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    push(
        &mut args,
        &["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"],
    );
    args.push(source.as_os_str().to_owned());
    push(&mut args, &["-map", "0:v:0"]);
    if probe.audio.is_some() {
        push(&mut args, &["-map", "0:a:0"]);
    }
    push(&mut args, &["-vf", &video_filters(probe, spec), "-c:v", encoder.name()]);
    let bitrate = kbps(spec.video_bitrate);
    match encoder {
        H264Encoder::Libx264 => push(
            &mut args,
            &[
                "-preset",
                "veryfast",
                "-b:v",
                &bitrate,
                "-maxrate",
                &kbps(spec.video_bitrate * 7 / 5),
                "-bufsize",
                &kbps(spec.video_bitrate * 14 / 5),
                "-profile:v",
                "high",
            ],
        ),
        H264Encoder::VideoToolbox | H264Encoder::MediaFoundation => push(&mut args, &["-b:v", &bitrate]),
    }
    push(&mut args, &["-pix_fmt", "yuv420p"]);
    match &probe.audio {
        Some(audio) if audio_passes_through(audio, spec) => push(&mut args, &["-c:a", "copy"]),
        Some(_) => push(
            &mut args,
            &["-c:a", "aac", "-b:a", &kbps(spec.audio_bitrate), "-ac", "2"],
        ),
        None => push(&mut args, &["-an"]),
    }
    push(
        &mut args,
        &[
            "-sn",
            "-dn",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-movflags",
            "+faststart",
            "-max_muxing_queue_size",
            "4096",
            "-f",
            "mp4",
        ],
    );
    args.push(output.as_os_str().to_owned());
    args
}

fn push(args: &mut Vec<OsString>, items: &[&str]) {
    args.extend(items.iter().map(OsString::from));
}

/// AAC with a known rate at or under the passthrough limit is copied; anything else is re-encoded.
fn audio_passes_through(audio: &AudioProbe, spec: &PlaybackSpec) -> bool {
    audio.codec == "aac" && audio.bit_rate.is_some_and(|rate| rate <= spec.max_audio_passthrough)
}

/// The last non-empty stderr line, with the source and output paths replaced, at most 200 characters.
fn redacted_stderr(stderr: &str, paths: &[&Path]) -> String {
    let mut line = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string();
    for path in paths {
        let text = path.to_string_lossy();
        if !text.is_empty() {
            line = line.replace(text.as_ref(), "<file>");
        }
    }
    line.chars().take(200).collect()
}

/// The encoder found for one ffmpeg executable: `-encoders` runs once per executable.
type EncoderCache = Arc<Mutex<Option<(PathBuf, Option<H264Encoder>)>>>;

/// `VideoTranscoderPort` over ffmpeg/ffprobe from `PATH`. Clones share the encoder cache.
#[derive(Clone, Default)]
pub struct FfmpegVideoTranscoder {
    encoder: EncoderCache,
}

impl FfmpegVideoTranscoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn encoder_for(&self, ffmpeg: &Path, working_directory: &Path) -> Option<H264Encoder> {
        if let Some((path, encoder)) = self.encoder.lock().as_ref() {
            if path == ffmpeg {
                return *encoder;
            }
        }
        let mut command = Command::new(ffmpeg);
        command.args(["-hide_banner", "-encoders"]);
        let encoder = run(command, working_directory, ENCODERS_TIMEOUT_S)
            .ok()
            .filter(|completed| completed.returncode == 0)
            .and_then(|completed| pick_encoder(&completed.stdout));
        *self.encoder.lock() = Some((ffmpeg.to_path_buf(), encoder));
        encoder
    }

    fn transcode_blocking(
        &self,
        source: &Path,
        output: &Path,
        spec: &PlaybackSpec,
    ) -> Result<TranscodeOutcome, DomainError> {
        let (Some(ffmpeg), Some(ffprobe)) = (tool_path("ffmpeg"), tool_path("ffprobe")) else {
            return Err(unsupported("ffmpeg and ffprobe are required for playback copies"));
        };
        let working_directory = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&working_directory).map_err(|_| failed("cannot create the output directory"))?;
        let Some(encoder) = self.encoder_for(&ffmpeg, &working_directory) else {
            return Err(unsupported("ffmpeg has no H.264 encoder"));
        };
        let probe =
            probe(&ffprobe, source, &working_directory)?.ok_or_else(|| failed("ffprobe could not read the video"))?;
        if !probe.has_video {
            return Err(unsupported("the file has no video stream"));
        }
        if probe.hdr {
            return Err(unsupported("HDR videos are not tone-mapped on this host"));
        }
        let timeout = transcode_timeout(probe.duration_ms);
        let mut command = Command::new(&ffmpeg);
        command.args(ffmpeg_args(source, output, &probe, encoder, spec));
        let completed = match run(command, &working_directory, timeout.as_secs_f64()) {
            Ok(completed) => completed,
            Err(error) => {
                let _ = std::fs::remove_file(output);
                return Err(error);
            }
        };
        if completed.returncode != 0 {
            let _ = std::fs::remove_file(output);
            let detail = redacted_stderr(&completed.stderr, &[source, output]);
            return Err(failed(if detail.is_empty() {
                format!("ffmpeg failed ({})", completed.returncode)
            } else {
                format!("ffmpeg failed ({}): {detail}", completed.returncode)
            }));
        }
        match read_back(&ffprobe, output, &working_directory) {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let _ = std::fs::remove_file(output);
                Err(error)
            }
        }
    }
}

/// Size, display dimensions and duration of the written copy; a copy that kept a rotation is rejected.
fn read_back(ffprobe: &Path, output: &Path, working_directory: &Path) -> Result<TranscodeOutcome, DomainError> {
    let size_bytes = std::fs::metadata(output)
        .map_err(|_| failed("ffmpeg wrote no output"))?
        .len() as i64;
    let written = probe(ffprobe, output, working_directory)?.ok_or_else(|| failed("the copy is unreadable"))?;
    if written.rotation != 0 {
        return Err(failed("the copy kept a rotation"));
    }
    let (Some(width), Some(height)) = (written.width, written.height) else {
        return Err(failed("the copy has no video size"));
    };
    if size_bytes == 0 {
        return Err(failed("ffmpeg wrote an empty file"));
    }
    Ok(TranscodeOutcome {
        width,
        height,
        duration_ms: written.duration_ms,
        size_bytes,
    })
}

/// `Ok(None)` when ffprobe cannot read the file.
fn probe(ffprobe: &Path, path: &Path, working_directory: &Path) -> Result<Option<VideoProbe>, DomainError> {
    let mut command = Command::new(ffprobe);
    command
        .args(["-v", "quiet", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path);
    let completed = run(command, working_directory, PROBE_TIMEOUT_S)?;
    if completed.returncode != 0 {
        return Ok(None);
    }
    Ok(match serde_json::from_str::<Value>(&completed.stdout) {
        Ok(Value::Object(data)) => Some(parse_probe(&data)),
        _ => None,
    })
}

fn run(mut command: Command, working_directory: &Path, timeout_s: f64) -> Result<CompletedProcess, DomainError> {
    let tool = Path::new(command.get_program())
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tool".to_string());
    harden_command(&mut command);
    command.current_dir(working_directory);
    match run_with_timeout(command, Duration::from_secs_f64(timeout_s)) {
        Ok(Some(completed)) => Ok(completed),
        Ok(None) => Err(failed(format!("{tool} timed out after {} s", format_g(timeout_s)))),
        Err(error) => Err(failed(format!("{tool} could not start ({:?})", error.kind()))),
    }
}

#[async_trait]
impl VideoTranscoderPort for FfmpegVideoTranscoder {
    async fn transcode(
        &self,
        source: &PlaybackSource,
        output: &Path,
        spec: &PlaybackSpec,
    ) -> Result<TranscodeOutcome, DomainError> {
        let PlaybackSource::Path(source) = source else {
            return Err(unsupported("ffmpeg reads local files only"));
        };
        let transcoder = self.clone();
        let source = source.clone();
        let output = output.to_path_buf();
        let spec = *spec;
        tokio::task::spawn_blocking(move || transcoder.transcode_blocking(&source, &output, &spec))
            .await
            .map_err(|_| failed("the transcode task was interrupted"))?
    }
}

#[cfg(test)]
mod tests {
    use bento_domain::playback::PLAYBACK_SPEC;
    use serde_json::json;

    use super::*;

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect()
    }

    fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let index = args.iter().position(|arg| arg == flag)?;
        args.get(index + 1).map(String::as_str)
    }

    fn phone_probe() -> Map<String, Value> {
        json!({
            "streams": [
                {
                    "codec_type": "video", "codec_name": "hevc", "width": 1920, "height": 1080,
                    "avg_frame_rate": "60000/1001", "r_frame_rate": "60/1", "color_transfer": "bt709",
                    "duration": "29.545",
                    "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]
                },
                {"codec_type": "audio", "codec_name": "aac", "bit_rate": "256000", "channels": 2}
            ],
            "format": {"duration": "29.600", "size": "63725972"}
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn encoders_are_picked_by_preference() {
        let listing = "Encoders:\n V..... = Video\n A..... = Audio\n ------\n V....D h264_videotoolbox    VideoToolbox \
                       H.264 Encoder\n V....D libx264              libx264 H.264 / AVC\n A....D aac   AAC\n";
        assert_eq!(pick_encoder(listing), Some(H264Encoder::Libx264));
        assert_eq!(
            pick_encoder(" V....D h264_mf  H264 via MediaFoundation\n V....D h264_videotoolbox  VT\n"),
            Some(H264Encoder::VideoToolbox)
        );
        assert_eq!(
            pick_encoder(" V....D h264_mf  H264 via MediaFoundation\n"),
            Some(H264Encoder::MediaFoundation)
        );
        assert_eq!(
            pick_encoder(" V....D mpeg4  MPEG-4\n A....D libx264 not a video encoder\n"),
            None
        );
        assert_eq!(pick_encoder(""), None);
    }

    #[test]
    fn probes_read_display_size_rate_transfer_and_audio() {
        let probe = parse_probe(&phone_probe());
        assert!(probe.has_video);
        assert_eq!(
            (probe.width, probe.height, probe.rotation),
            (Some(1080), Some(1920), 270)
        );
        assert_eq!(probe.duration_ms, Some(29_545));
        assert!((probe.fps.unwrap() - 59.94).abs() < 0.01);
        assert!(!probe.hdr);
        assert_eq!(
            probe.audio,
            Some(AudioProbe {
                codec: "aac".into(),
                bit_rate: Some(256_000)
            })
        );

        let hdr = json!({"streams": [{"codec_type": "video", "width": 3840, "height": 2160,
            "avg_frame_rate": "0/0", "r_frame_rate": "30/1", "color_transfer": "arib-std-b67"}]});
        let hdr = parse_probe(hdr.as_object().unwrap());
        assert!(hdr.hdr);
        assert_eq!(hdr.fps, Some(30.0));
        assert_eq!(hdr.audio, None);

        let audio_only = parse_probe(
            json!({"streams": [{"codec_type": "audio", "codec_name": "mp3"}]})
                .as_object()
                .unwrap(),
        );
        assert!(!audio_only.has_video);
    }

    #[test]
    fn a_rotated_60fps_phone_video_is_scaled_to_720_capped_at_30fps_and_keeps_its_aac() {
        let probe = parse_probe(&phone_probe());
        let args = strings(&ffmpeg_args(
            Path::new("/data/in.mp4"),
            Path::new("/data/out.playback.mp4"),
            &probe,
            H264Encoder::Libx264,
            &PLAYBACK_SPEC,
        ));
        assert_eq!(
            args[..6],
            ["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"]
        );
        assert_eq!(args[6], "/data/in.mp4");
        assert_eq!(args.last().map(String::as_str), Some("/data/out.playback.mp4"));
        assert_eq!(value_after(&args, "-vf"), Some("scale=720:-2,fps=30"));
        assert_eq!(value_after(&args, "-c:v"), Some("libx264"));
        assert_eq!(value_after(&args, "-preset"), Some("veryfast"));
        assert_eq!(value_after(&args, "-b:v"), Some("2500k"));
        assert_eq!(value_after(&args, "-maxrate"), Some("3500k"));
        assert_eq!(value_after(&args, "-bufsize"), Some("7000k"));
        assert_eq!(value_after(&args, "-profile:v"), Some("high"));
        assert_eq!(value_after(&args, "-pix_fmt"), Some("yuv420p"));
        assert_eq!(value_after(&args, "-c:a"), Some("copy"));
        assert_eq!(value_after(&args, "-movflags"), Some("+faststart"));
        assert_eq!(value_after(&args, "-map_metadata"), Some("-1"));
        assert_eq!(value_after(&args, "-f"), Some("mp4"));
        assert_eq!(
            args.iter().filter(|arg| *arg == "-map").count(),
            2,
            "first video and first audio stream only"
        );
    }

    #[test]
    fn landscape_sources_scale_by_height_and_other_audio_is_reencoded() {
        let probe = VideoProbe {
            has_video: true,
            width: Some(3840),
            height: Some(2160),
            fps: Some(30.0),
            audio: Some(AudioProbe {
                codec: "opus".into(),
                bit_rate: Some(96_000),
            }),
            ..VideoProbe::default()
        };
        let args = strings(&ffmpeg_args(
            Path::new("in.mkv"),
            Path::new("out.mp4"),
            &probe,
            H264Encoder::VideoToolbox,
            &PLAYBACK_SPEC,
        ));
        assert_eq!(value_after(&args, "-vf"), Some("scale=-2:720"));
        assert_eq!(value_after(&args, "-c:v"), Some("h264_videotoolbox"));
        assert_eq!(value_after(&args, "-b:v"), Some("2500k"));
        assert!(!args.iter().any(|arg| arg == "-preset" || arg == "-maxrate"));
        assert_eq!(value_after(&args, "-c:a"), Some("aac"));
        assert_eq!(value_after(&args, "-b:a"), Some("128k"));
        assert_eq!(value_after(&args, "-ac"), Some("2"));

        let loud = VideoProbe {
            audio: Some(AudioProbe {
                codec: "aac".into(),
                bit_rate: Some(384_000),
            }),
            ..probe.clone()
        };
        let args = strings(&ffmpeg_args(
            Path::new("a"),
            Path::new("b"),
            &loud,
            H264Encoder::Libx264,
            &PLAYBACK_SPEC,
        ));
        assert_eq!(value_after(&args, "-c:a"), Some("aac"));
        let unknown_rate = VideoProbe {
            audio: Some(AudioProbe {
                codec: "aac".into(),
                bit_rate: None,
            }),
            ..probe
        };
        let args = strings(&ffmpeg_args(
            Path::new("a"),
            Path::new("b"),
            &unknown_rate,
            H264Encoder::MediaFoundation,
            &PLAYBACK_SPEC,
        ));
        assert_eq!(value_after(&args, "-c:a"), Some("aac"));
        assert_eq!(value_after(&args, "-c:v"), Some("h264_mf"));
    }

    #[test]
    fn small_odd_and_unknown_sizes_are_never_upscaled_and_stay_even() {
        let sized = |width, height| VideoProbe {
            has_video: true,
            width,
            height,
            ..VideoProbe::default()
        };
        assert_eq!(
            video_filters(&sized(Some(640), Some(360)), &PLAYBACK_SPEC),
            "scale=-2:360"
        );
        assert_eq!(
            video_filters(&sized(Some(719), Some(1280)), &PLAYBACK_SPEC),
            "scale=718:-2"
        );
        assert_eq!(
            video_filters(&sized(Some(1080), Some(1080)), &PLAYBACK_SPEC),
            "scale=720:-2"
        );
        assert_eq!(
            video_filters(&sized(None, None), &PLAYBACK_SPEC),
            "scale='if(lte(iw,ih),trunc(min(720,iw)/2)*2,-2)':'if(lte(iw,ih),-2,trunc(min(720,ih)/2)*2)'"
        );
        let vfr = VideoProbe {
            fps: Some(30.02),
            ..sized(Some(1920), Some(1080))
        };
        assert_eq!(video_filters(&vfr, &PLAYBACK_SPEC), "scale=-2:720");
        let slow_motion = VideoProbe {
            fps: Some(240.0),
            ..vfr
        };
        assert_eq!(video_filters(&slow_motion, &PLAYBACK_SPEC), "scale=-2:720,fps=30");
    }

    #[test]
    fn videos_without_audio_get_no_audio_track() {
        let probe = VideoProbe {
            has_video: true,
            width: Some(1920),
            height: Some(1080),
            ..VideoProbe::default()
        };
        let args = strings(&ffmpeg_args(
            Path::new("a"),
            Path::new("b"),
            &probe,
            H264Encoder::Libx264,
            &PLAYBACK_SPEC,
        ));
        assert!(args.iter().any(|arg| arg == "-an"));
        assert!(!args.iter().any(|arg| arg == "0:a:0" || arg == "-c:a"));
    }

    #[test]
    fn ffmpeg_errors_never_carry_the_paths() {
        let source = Path::new("/home/someone/Videos/holiday.mp4");
        let output = Path::new("/var/cache/bento/x.playback.mp4");
        let stderr = "frame=1\n/home/someone/Videos/holiday.mp4: Invalid data found when processing input\n\n";
        assert_eq!(
            redacted_stderr(stderr, &[source, output]),
            "<file>: Invalid data found when processing input"
        );
        assert_eq!(
            redacted_stderr(
                "Error opening output file /var/cache/bento/x.playback.mp4.",
                &[source, output]
            ),
            "Error opening output file <file>."
        );
        assert_eq!(redacted_stderr("", &[source]), "");
    }

    #[tokio::test]
    async fn content_uris_are_unsupported_here() {
        let dir = tempfile::tempdir().unwrap();
        let error = FfmpegVideoTranscoder::new()
            .transcode(
                &PlaybackSource::ContentUri("content://media/external/video/media/7".into()),
                &dir.path().join("out.mp4"),
                &PLAYBACK_SPEC,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, TRANSCODE_UNSUPPORTED);
    }

    #[tokio::test]
    async fn ffmpeg_writes_a_fast_start_30fps_copy() {
        let Some(ffmpeg) = tool_path("ffmpeg") else {
            eprintln!("skipping: ffmpeg not found");
            return;
        };
        if tool_path("ffprobe").is_none() {
            eprintln!("skipping: ffprobe not found");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.mp4");
        let status = Command::new(&ffmpeg)
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=640x360:rate=60:duration=1",
            ])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=1"])
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "96k", "-shortest", "-y"])
            .arg(&clip)
            .stdin(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());

        let transcoder = FfmpegVideoTranscoder::new();
        let output = dir.path().join("out").join("clip.playback.mp4");
        let result = transcoder
            .transcode(&PlaybackSource::Path(clip.clone()), &output, &PLAYBACK_SPEC)
            .await;
        let outcome = match result {
            Err(error) if error.code == TRANSCODE_UNSUPPORTED => {
                eprintln!("skipping: this ffmpeg has no H.264 encoder");
                return;
            }
            other => other.unwrap(),
        };
        assert_eq!((outcome.width, outcome.height), (640, 360));
        assert!(outcome.size_bytes > 0);
        assert_eq!(outcome.size_bytes, std::fs::metadata(&output).unwrap().len() as i64);
        assert!(outcome.duration_ms.is_some_and(|ms| (800..=1300).contains(&ms)));

        let bytes = std::fs::read(&output).unwrap();
        let find = |tag: &[u8]| bytes.windows(4).position(|window| window == tag);
        assert!(find(b"moov").unwrap() < find(b"mdat").unwrap(), "moov before mdat");

        let written = probe(&tool_path("ffprobe").unwrap(), &output, dir.path())
            .unwrap()
            .unwrap();
        assert!(written.fps.is_some_and(|fps| fps <= 30.5));
        assert_eq!(written.audio.map(|audio| audio.codec), Some("aac".to_string()));
        assert_eq!(written.rotation, 0);
    }
}
