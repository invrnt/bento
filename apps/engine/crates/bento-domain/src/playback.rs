//! Video playback copies: a 720p H.264/AAC MP4 that other devices stream instead of the original
//! (`docs/architecture/video-playback-copies.md`). Pure rules only: which videos get one, what it looks like, and
//! whether a finished copy is worth keeping.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::assets::{Asset, AssetKind};
use crate::str_enum;

/// What a playback copy is encoded to. Hosts may round dimensions to even numbers and keep the source frame rate
/// when it is already at or under `max_fps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybackSpec {
    /// Target length of the shorter side in pixels (never upscaled).
    pub short_side: i64,
    /// Frames per second cap; faster sources (slow motion, 60 fps) are reduced to this.
    pub max_fps: i64,
    /// Average H.264 video bitrate in bits per second.
    pub video_bitrate: i64,
    /// AAC audio bitrate in bits per second (hosts may pass AAC audio at or under `max_audio_passthrough` through).
    pub audio_bitrate: i64,
    pub max_audio_passthrough: i64,
}

/// 720p at about 2.5 Mbps: ~0.33 MB/s, a quarter of a typical Telegram download, so playback starts at once.
pub const PLAYBACK_SPEC: PlaybackSpec = PlaybackSpec {
    short_side: 720,
    max_fps: 30,
    video_bitrate: 2_500_000,
    audio_bitrate: 128_000,
    max_audio_passthrough: 320_000,
};

/// Videos under this average rate (bytes per second) already stream fine from Telegram and get no copy.
pub const MIN_SOURCE_BYTES_PER_SECOND: f64 = 600_000.0;
/// Clips shorter than this get no copy.
pub const MIN_DURATION_MS: i64 = 1_000;
/// A copy is kept only when it is at most this fraction of the original's size.
pub const MAX_COPY_RATIO: f64 = 0.7;
/// Failed attempts before an asset is left alone.
pub const MAX_ATTEMPTS: i64 = 3;
/// MIME type and file name suffix of every copy.
pub const PLAYBACK_MIME_TYPE: &str = "video/mp4";
pub const PLAYBACK_FILENAME_SUFFIX: &str = ".playback.mp4";
/// Error code a transcoder returns when this host cannot make a copy of this video (no H.264 encoder, HDR on a host
/// that cannot tone-map, a codec the system cannot decode). The asset is marked skipped and never retried here.
pub const TRANSCODE_UNSUPPORTED: &str = "transcode_unsupported";
/// The shortest transcode timeout; longer videos get three times their duration.
pub const MIN_TRANSCODE_TIMEOUT: Duration = Duration::from_secs(120);
/// The transcode timeout when the duration is unknown.
pub const UNKNOWN_DURATION_TIMEOUT: Duration = Duration::from_secs(1200);

/// `max(120 s, 3 × duration)`; 20 minutes when the duration is unknown. Transcoders enforce it themselves.
pub fn transcode_timeout(duration_ms: Option<i64>) -> Duration {
    match duration_ms.filter(|ms| *ms > 0) {
        Some(ms) => Duration::from_millis(ms.saturating_mul(3) as u64).max(MIN_TRANSCODE_TIMEOUT),
        None => UNKNOWN_DURATION_TIMEOUT,
    }
}

str_enum! {
    /// Per-device outcome for one video (`playback_copies.state`; local, never synced).
    pub enum PlaybackState {
        /// A playback blob exists (made here or synced from another device).
        Ready = "ready",
        /// Not needed (low bitrate, short, copy not smaller) or not possible on this host.
        Skipped = "skipped",
        /// This device cannot read the original without downloading it.
        NoSource = "no_source",
        /// The last attempt failed; retried until `MAX_ATTEMPTS`.
        Failed = "failed",
    }
}

/// Does this video need a playback copy? Live videos of at least 1 s whose average rate is over
/// [`MIN_SOURCE_BYTES_PER_SECOND`]: lighter videos (including compressed 1080p lectures or screencasts) already
/// stream without stalling on Telegram and cannot shrink by 30 % at `PLAYBACK_SPEC`'s 2.5 Mbps target.
pub fn needs_playback_copy(asset: &Asset) -> bool {
    if asset.kind != AssetKind::Video || asset.deleted_at.is_some() {
        return false;
    }
    let meta = &asset.metadata;
    let Some(duration_ms) = meta.duration_ms.filter(|ms| *ms >= MIN_DURATION_MS) else {
        return false;
    };
    let bytes_per_second = meta.size_bytes as f64 / (duration_ms as f64 / 1000.0);
    bytes_per_second > MIN_SOURCE_BYTES_PER_SECOND
}

/// Keep a finished copy only when it saves enough to matter.
pub fn copy_is_worth_keeping(original_bytes: i64, copy_bytes: i64) -> bool {
    copy_bytes > 0 && (copy_bytes as f64) <= original_bytes as f64 * MAX_COPY_RATIO
}

/// `<stem>.playback.mp4` for an original file name.
pub fn playback_filename(original_filename: &str) -> String {
    let stem = match original_filename.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => original_filename,
    };
    format!("{stem}{PLAYBACK_FILENAME_SUFFIX}")
}

#[cfg(test)]
mod tests {

    #[test]
    fn transcode_timeout_is_three_times_the_duration_with_a_floor() {
        assert_eq!(transcode_timeout(Some(10_000)), Duration::from_secs(120));
        assert_eq!(transcode_timeout(Some(100_000)), Duration::from_secs(300));
        assert_eq!(transcode_timeout(None), Duration::from_secs(1200));
        assert_eq!(transcode_timeout(Some(0)), Duration::from_secs(1200));
    }

    use super::*;
    use crate::assets::{AssetMetadata, AssetMode, ProcessingState};

    fn video(width: Option<i64>, height: Option<i64>, size_bytes: i64, duration_ms: Option<i64>) -> Asset {
        let mut metadata = AssetMetadata::unchecked("clip.mp4", "video/mp4", size_bytes, "a".repeat(64));
        metadata.width = width;
        metadata.height = height;
        metadata.duration_ms = duration_ms;
        let now = chrono::Utc::now();
        Asset::new(
            "asset_1",
            AssetKind::Video,
            AssetMode::Photos,
            None,
            "clip.mp4",
            metadata,
            ProcessingState::Created,
            false,
            now,
            now,
        )
        .unwrap()
    }

    #[test]
    fn phone_1080p_videos_need_a_copy() {
        assert!(needs_playback_copy(&video(
            Some(1920),
            Some(1080),
            63_725_972,
            Some(29_545)
        )));
    }

    #[test]
    fn small_light_or_short_videos_do_not() {
        assert!(!needs_playback_copy(&video(
            Some(1280),
            Some(720),
            9_000_000,
            Some(60_000)
        )));
        // Compressed 1080p lecture/screencast (200 MB over 45 min ≈ 74 KB/s): already streams cleanly and
        // transcoding at 2.5 Mbps would inflate it.
        assert!(!needs_playback_copy(&video(
            Some(1920),
            Some(1080),
            200_000_000,
            Some(2_700_000)
        )));
        assert!(!needs_playback_copy(&video(None, None, 9_000_000, Some(60_000))));
        assert!(!needs_playback_copy(&video(
            Some(1920),
            Some(1080),
            5_000_000,
            Some(500)
        )));
        assert!(!needs_playback_copy(&video(Some(1920), Some(1080), 5_000_000, None)));
    }

    #[test]
    fn heavy_720p_and_unknown_sizes_do() {
        assert!(needs_playback_copy(&video(
            Some(1280),
            Some(720),
            90_000_000,
            Some(60_000)
        )));
        assert!(needs_playback_copy(&video(None, None, 90_000_000, Some(60_000))));
    }

    #[test]
    fn copies_must_save_at_least_thirty_percent() {
        assert!(copy_is_worth_keeping(100, 70));
        assert!(!copy_is_worth_keeping(100, 71));
        assert!(!copy_is_worth_keeping(100, 0));
    }

    #[test]
    fn file_names() {
        assert_eq!(playback_filename("20261209_194239.mp4"), "20261209_194239.playback.mp4");
        assert_eq!(playback_filename("clip"), "clip.playback.mp4");
        assert_eq!(playback_filename(".hidden"), ".hidden.playback.mp4");
    }
}
