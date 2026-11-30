from __future__ import annotations

import pytest

from bento.domain.media_buckets import (
    RECOMMENDED_BUCKET_KINDS,
    BucketKind,
    classify_bucket,
    classify_folder_sample,
)

CASES: list[tuple[str, str, BucketKind]] = [
    # Camera (Pixel, Samsung, Xiaomi, Huawei, OnePlus, Motorola, Sony, HTC, Fuji-style)
    ("DCIM/Camera/", "Camera", BucketKind.CAMERA),
    ("DCIM/Camera", "Camera", BucketKind.CAMERA),
    ("dcim/camera/", "camera", BucketKind.CAMERA),
    ("/DCIM/Camera/", "Camera", BucketKind.CAMERA),
    ("DCIM\\Camera\\", "Camera", BucketKind.CAMERA),
    ("DCIM/100ANDRO/", "100ANDRO", BucketKind.CAMERA),
    ("DCIM/100MEDIA/", "100MEDIA", BucketKind.CAMERA),
    ("DCIM/100_FUJI/", "100_FUJI", BucketKind.CAMERA),
    ("DCIM/101CANON/", "101CANON", BucketKind.CAMERA),
    ("DCIM/100NIKON/", "100NIKON", BucketKind.CAMERA),
    ("DCIM/", "DCIM", BucketKind.CAMERA),
    # Screenshots
    ("DCIM/Screenshots/", "Screenshots", BucketKind.SCREENSHOTS),
    ("Pictures/Screenshots/", "Screenshots", BucketKind.SCREENSHOTS),
    ("Pictures/Screenshot/", "Screenshot", BucketKind.SCREENSHOTS),
    ("DCIM/ScreenShots/", "ScreenShots", BucketKind.SCREENSHOTS),
    ("Screenshots/", "Screenshots", BucketKind.SCREENSHOTS),
    # Screen recordings
    ("Movies/ScreenRecord/", "ScreenRecord", BucketKind.SCREEN_RECORDINGS),
    ("DCIM/ScreenRecorder/", "ScreenRecorder", BucketKind.SCREEN_RECORDINGS),
    ("Movies/Screen recordings/", "Screen recordings", BucketKind.SCREEN_RECORDINGS),
    ("DCIM/Screen recordings/", "Screen recordings", BucketKind.SCREEN_RECORDINGS),
    ("Movies/Screenrecording/", "Screenrecording", BucketKind.SCREEN_RECORDINGS),
    # Messaging
    (
        "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/",
        "WhatsApp Images",
        BucketKind.MESSAGING,
    ),
    (
        "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Video/",
        "WhatsApp Video",
        BucketKind.MESSAGING,
    ),
    ("WhatsApp/Media/WhatsApp Images/", "WhatsApp Images", BucketKind.MESSAGING),
    ("WhatsApp/Media/WhatsApp Video/", "WhatsApp Video", BucketKind.MESSAGING),
    ("WhatsApp/Media/WhatsApp Images/Sent/", "Sent", BucketKind.MESSAGING),
    ("Android/media/com.whatsapp.w4b/WhatsApp Business/Media/", "Media", BucketKind.MESSAGING),
    ("Pictures/Telegram/", "Telegram", BucketKind.MESSAGING),
    ("Telegram/Telegram Images/", "Telegram Images", BucketKind.MESSAGING),
    ("Telegram/Telegram Video/", "Telegram Video", BucketKind.MESSAGING),
    (
        "Android/media/org.telegram.messenger/Telegram/Telegram Images/",
        "Telegram Images",
        BucketKind.MESSAGING,
    ),
    ("Pictures/Signal/", "Signal", BucketKind.MESSAGING),
    ("Pictures/Messenger/", "Messenger", BucketKind.MESSAGING),
    ("Android/media/com.facebook.orca/", "com.facebook.orca", BucketKind.MESSAGING),
    ("Pictures/Viber/", "Viber", BucketKind.MESSAGING),
    # Downloads
    ("Download/", "Download", BucketKind.DOWNLOADS),
    ("Download/Fotos viaje/", "Fotos viaje", BucketKind.DOWNLOADS),
    ("Downloads/", "Downloads", BucketKind.DOWNLOADS),
    # Apps
    ("Pictures/Instagram/", "Instagram", BucketKind.APPS),
    ("Pictures/Snapseed/", "Snapseed", BucketKind.APPS),
    ("Movies/TikTok/", "TikTok", BucketKind.APPS),
    ("Pictures/Lightroom/", "Lightroom", BucketKind.APPS),
    ("Movies/CapCut/", "CapCut", BucketKind.APPS),
    # Other
    ("Pictures/", "Pictures", BucketKind.OTHER),
    ("DCIM/Facebook/", "Facebook", BucketKind.OTHER),
    ("DCIM/Camera/Raw/", "Raw", BucketKind.OTHER),
    ("Documents/Scans/", "Scans", BucketKind.OTHER),
    ("Notes/", "Notes", BucketKind.OTHER),
    ("Android/data/com.example.app/files/", "files", BucketKind.OTHER),
    ("Signalling/", "Signalling", BucketKind.OTHER),
]


@pytest.mark.parametrize(("relative_path", "bucket_name", "expected"), CASES)
def test_classify_bucket_real_paths(
    relative_path: str, bucket_name: str, expected: BucketKind
) -> None:
    assert classify_bucket(relative_path, bucket_name) is expected


def test_at_least_forty_real_paths() -> None:
    assert len(CASES) >= 40


def test_empty_relative_path_falls_back_to_bucket_name() -> None:
    assert classify_bucket("", "Screenshots") is BucketKind.SCREENSHOTS
    assert classify_bucket("", "") is BucketKind.OTHER


def test_only_camera_is_recommended() -> None:
    assert RECOMMENDED_BUCKET_KINDS == frozenset({BucketKind.CAMERA})


@pytest.mark.parametrize(
    ("camera", "sampled", "expected"),
    [
        (10, 10, True),
        (8, 10, True),
        (7, 10, False),
        (9, 9, False),
        (0, 0, False),
        (80, 100, True),
        (79, 100, False),
    ],
)
def test_classify_folder_sample(camera: int, sampled: int, expected: bool) -> None:
    assert classify_folder_sample(camera, sampled) is expected
