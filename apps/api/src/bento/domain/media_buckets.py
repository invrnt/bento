from __future__ import annotations

import re
from enum import StrEnum


class BucketKind(StrEnum):
    CAMERA = "camera"
    SCREENSHOTS = "screenshots"
    SCREEN_RECORDINGS = "screen_recordings"
    MESSAGING = "messaging"
    DOWNLOADS = "downloads"
    APPS = "apps"
    OTHER = "other"


RECOMMENDED_BUCKET_KINDS: frozenset[BucketKind] = frozenset({BucketKind.CAMERA})

_MIN_SAMPLED_FILES = 10
_MIN_CAMERA_RATIO = 0.8

# First match wins; order matters (e.g. DCIM/Screenshots is not CAMERA, and a
# WhatsApp folder under Pictures/ is MESSAGING, not APPS).
_RULES: tuple[tuple[BucketKind, re.Pattern[str]], ...] = (
    (
        BucketKind.SCREEN_RECORDINGS,
        re.compile(r"(?:^|/)screen[ _-]?(?:recordings?|recorder|records?)/", re.IGNORECASE),
    ),
    (BucketKind.SCREENSHOTS, re.compile(r"(?:^|/)screen[ _-]?shots?/", re.IGNORECASE)),
    (
        BucketKind.MESSAGING,
        re.compile(
            r"\b(?:whatsapp|telegram|signal|messenger|viber)\b|com\.facebook\.orca",
            re.IGNORECASE,
        ),
    ),
    (
        BucketKind.CAMERA,
        re.compile(r"^DCIM/(?:(?:Camera|100ANDRO|100MEDIA|\d{3}[A-Z_]{5})/)?$", re.IGNORECASE),
    ),
    (BucketKind.DOWNLOADS, re.compile(r"^Downloads?/", re.IGNORECASE)),
    (BucketKind.APPS, re.compile(r"^(?:Pictures|Movies)/.+", re.IGNORECASE)),
)


def _normalise(path: str) -> str:
    cleaned = "/".join(part for part in path.replace("\\", "/").split("/") if part)
    return f"{cleaned}/" if cleaned else ""


def classify_bucket(relative_path: str, bucket_name: str) -> BucketKind:
    path = _normalise(relative_path) or _normalise(bucket_name)
    for kind, pattern in _RULES:
        if pattern.search(path):
            return kind
    return BucketKind.OTHER


def classify_folder_sample(camera_exif_files: int, sampled_files: int) -> bool:
    if sampled_files < _MIN_SAMPLED_FILES:
        return False
    return camera_exif_files / sampled_files >= _MIN_CAMERA_RATIO
