"""What the media metadata extractor returns to the ingestion service."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import UTC, datetime
from typing import Any

from bento.domain.assets import MediaSubtype
from bento.domain.photo_time import CaptureEvidence

# Placeholder of `CaptureEvidence.uploaded_at` in extracted evidence; the ingestion service sets the real one.
UNSET_UPLOADED_AT = datetime(1970, 1, 1, tzinfo=UTC)


@dataclass(frozen=True, slots=True)
class MediaFacts:
    """What the file says about the media itself, stored on `AssetMetadata` (`UploadAssetCommand.facts`)."""

    width: int | None = None  # original, orientation applied
    height: int | None = None
    duration_ms: int | None = None
    gps_lat: float | None = None  # 6 decimals; never sent to any service
    gps_lon: float | None = None
    camera_make: str | None = None
    camera_model: str | None = None
    media_subtype: MediaSubtype | None = None
    motion_video_bytes: int | None = None
    orientation: int | None = None  # EXIF 1-8


@dataclass(frozen=True, slots=True)
class ExtractedUploadMetadata:
    filename: str
    mime_type: str
    size_bytes: int
    sha256: str
    exif: dict[str, Any] | None
    evidence: CaptureEvidence  # `uploaded_at`/`zone` are filled by the ingestion service
    width: int | None = None
    height: int | None = None
    duration_ms: int | None = None
    orientation: int | None = None
    gps_lat: float | None = None
    gps_lon: float | None = None
    camera_make: str | None = None
    camera_model: str | None = None
    media_subtype: MediaSubtype | None = None
    motion_video_bytes: int | None = None

    def facts(self) -> MediaFacts:
        return MediaFacts(
            width=self.width,
            height=self.height,
            duration_ms=self.duration_ms,
            gps_lat=self.gps_lat,
            gps_lon=self.gps_lon,
            camera_make=self.camera_make,
            camera_model=self.camera_model,
            media_subtype=self.media_subtype,
            motion_video_bytes=self.motion_video_bytes,
            orientation=self.orientation,
        )
