//! Port of `bento/domain/media_buckets.py`.

use once_cell::sync::Lazy;
use regex::Regex;

crate::str_enum! {
    pub enum BucketKind {
        Camera = "camera",
        Screenshots = "screenshots",
        ScreenRecordings = "screen_recordings",
        Messaging = "messaging",
        Downloads = "downloads",
        Apps = "apps",
        Other = "other",
    }
}

pub const RECOMMENDED_BUCKET_KINDS: &[BucketKind] = &[BucketKind::Camera];

const MIN_SAMPLED_FILES: i64 = 10;
const MIN_CAMERA_RATIO: f64 = 0.8;

/// First match wins; order matters (e.g. DCIM/Screenshots is not CAMERA, and a
/// WhatsApp folder under Pictures/ is MESSAGING, not APPS).
static RULES: Lazy<Vec<(BucketKind, Regex)>> = Lazy::new(|| {
    let rule = |kind, pattern: &str| (kind, Regex::new(pattern).expect("valid bucket rule"));
    vec![
        rule(
            BucketKind::ScreenRecordings,
            r"(?i)(?:^|/)screen[ _-]?(?:recordings?|recorder|records?)/",
        ),
        rule(BucketKind::Screenshots, r"(?i)(?:^|/)screen[ _-]?shots?/"),
        rule(
            BucketKind::Messaging,
            r"(?i)\b(?:whatsapp|telegram|signal|messenger|viber)\b|com\.facebook\.orca",
        ),
        rule(
            BucketKind::Camera,
            r"(?i)^DCIM/(?:(?:Camera|100ANDRO|100MEDIA|\d{3}[A-Z_]{5})/)?$",
        ),
        rule(BucketKind::Downloads, r"(?i)^Downloads?/"),
        rule(BucketKind::Apps, r"(?i)^(?:Pictures|Movies)/.+"),
    ]
});

fn normalise(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let cleaned = replaced
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if cleaned.is_empty() {
        String::new()
    } else {
        format!("{cleaned}/")
    }
}

pub fn classify_bucket(relative_path: &str, bucket_name: &str) -> BucketKind {
    let mut path = normalise(relative_path);
    if path.is_empty() {
        path = normalise(bucket_name);
    }
    for (kind, pattern) in RULES.iter() {
        if pattern.is_match(&path) {
            return *kind;
        }
    }
    BucketKind::Other
}

pub fn classify_folder_sample(camera_exif_files: i64, sampled_files: i64) -> bool {
    if sampled_files < MIN_SAMPLED_FILES {
        return false;
    }
    camera_exif_files as f64 / sampled_files as f64 >= MIN_CAMERA_RATIO
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASES: &[(&str, &str, BucketKind)] = &[
        ("DCIM/Camera/", "Camera", BucketKind::Camera),
        ("DCIM/Camera", "Camera", BucketKind::Camera),
        ("dcim/camera/", "camera", BucketKind::Camera),
        ("/DCIM/Camera/", "Camera", BucketKind::Camera),
        ("DCIM\\Camera\\", "Camera", BucketKind::Camera),
        ("DCIM/100ANDRO/", "100ANDRO", BucketKind::Camera),
        ("DCIM/100MEDIA/", "100MEDIA", BucketKind::Camera),
        ("DCIM/100_FUJI/", "100_FUJI", BucketKind::Camera),
        ("DCIM/101CANON/", "101CANON", BucketKind::Camera),
        ("DCIM/100NIKON/", "100NIKON", BucketKind::Camera),
        ("DCIM/", "DCIM", BucketKind::Camera),
        ("DCIM/Screenshots/", "Screenshots", BucketKind::Screenshots),
        ("Pictures/Screenshots/", "Screenshots", BucketKind::Screenshots),
        ("Pictures/Screenshot/", "Screenshot", BucketKind::Screenshots),
        ("DCIM/ScreenShots/", "ScreenShots", BucketKind::Screenshots),
        ("Screenshots/", "Screenshots", BucketKind::Screenshots),
        ("Movies/ScreenRecord/", "ScreenRecord", BucketKind::ScreenRecordings),
        ("DCIM/ScreenRecorder/", "ScreenRecorder", BucketKind::ScreenRecordings),
        (
            "Movies/Screen recordings/",
            "Screen recordings",
            BucketKind::ScreenRecordings,
        ),
        (
            "DCIM/Screen recordings/",
            "Screen recordings",
            BucketKind::ScreenRecordings,
        ),
        (
            "Movies/Screenrecording/",
            "Screenrecording",
            BucketKind::ScreenRecordings,
        ),
        (
            "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/",
            "WhatsApp Images",
            BucketKind::Messaging,
        ),
        (
            "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/",
            "WhatsApp Video",
            BucketKind::Messaging,
        ),
        (
            "WhatsApp/Media/WhatsApp Images/",
            "WhatsApp Images",
            BucketKind::Messaging,
        ),
        (
            "WhatsApp/Media/WhatsApp Video/",
            "WhatsApp Video",
            BucketKind::Messaging,
        ),
        ("WhatsApp/Media/WhatsApp Images/Sent/", "Sent", BucketKind::Messaging),
        (
            "Android/media/com.whatsapp.w4b/WhatsApp Business/Media/",
            "Media",
            BucketKind::Messaging,
        ),
        ("Pictures/Telegram/", "Telegram", BucketKind::Messaging),
        ("Telegram/Telegram Images/", "Telegram Images", BucketKind::Messaging),
        ("Telegram/Telegram Video/", "Telegram Video", BucketKind::Messaging),
        (
            "Android/media/org.telegram.messenger/Telegram/Telegram Images/",
            "Telegram Images",
            BucketKind::Messaging,
        ),
        ("Pictures/Signal/", "Signal", BucketKind::Messaging),
        ("Pictures/Messenger/", "Messenger", BucketKind::Messaging),
        (
            "Android/media/com.facebook.orca/",
            "com.facebook.orca",
            BucketKind::Messaging,
        ),
        ("Pictures/Viber/", "Viber", BucketKind::Messaging),
        ("Download/", "Download", BucketKind::Downloads),
        ("Download/Fotos viaje/", "Fotos viaje", BucketKind::Downloads),
        ("Downloads/", "Downloads", BucketKind::Downloads),
        ("Pictures/Instagram/", "Instagram", BucketKind::Apps),
        ("Pictures/Snapseed/", "Snapseed", BucketKind::Apps),
        ("Movies/TikTok/", "TikTok", BucketKind::Apps),
        ("Pictures/Lightroom/", "Lightroom", BucketKind::Apps),
        ("Movies/CapCut/", "CapCut", BucketKind::Apps),
        ("Pictures/", "Pictures", BucketKind::Other),
        ("DCIM/Facebook/", "Facebook", BucketKind::Other),
        ("DCIM/Camera/Raw/", "Raw", BucketKind::Other),
        ("Documents/Scans/", "Scans", BucketKind::Other),
        ("Notes/", "Notes", BucketKind::Other),
        ("Android/data/com.example.app/files/", "files", BucketKind::Other),
        ("Signalling/", "Signalling", BucketKind::Other),
    ];

    #[test]
    fn classify_bucket_real_paths() {
        assert!(CASES.len() >= 40);
        for (relative_path, bucket_name, expected) in CASES {
            assert_eq!(
                classify_bucket(relative_path, bucket_name),
                *expected,
                "{relative_path}"
            );
        }
    }

    #[test]
    fn empty_relative_path_falls_back_to_bucket_name() {
        assert_eq!(classify_bucket("", "Screenshots"), BucketKind::Screenshots);
        assert_eq!(classify_bucket("", ""), BucketKind::Other);
    }

    #[test]
    fn only_camera_is_recommended() {
        assert_eq!(RECOMMENDED_BUCKET_KINDS, &[BucketKind::Camera]);
    }

    #[test]
    fn folder_sample() {
        for (camera, sampled, expected) in [
            (10, 10, true),
            (8, 10, true),
            (7, 10, false),
            (9, 9, false),
            (0, 0, false),
            (80, 100, true),
            (79, 100, false),
        ] {
            assert_eq!(classify_folder_sample(camera, sampled), expected, "{camera}/{sampled}");
        }
    }
}
