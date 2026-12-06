from __future__ import annotations

import asyncio
from datetime import UTC, datetime
from pathlib import Path

import pytest
from tests.fixtures.media.builders import (
    FAKE_MP4,
    ExifSpec,
    ftyp_header,
    google_motion_xmp,
    insert_xmp,
    write_heic,
    write_jpeg,
    write_motion_photo,
    write_png,
)

from bento.adapters.media import metadata as metadata_module
from bento.adapters.media.metadata import LocalUploadMetadataExtractor, gps_datetime_utc, sniff_mime_type
from bento.adapters.media.video_tags import VideoTags
from bento.application.ingestion.metadata import ExtractedUploadMetadata
from bento.domain.assets import MediaSubtype

CAMERA = ExifSpec(
    make=" Google ",
    model="Pixel 8 Pro\x00",
    orientation=6,
    datetime_original="2024:03:05 10:11:12",
    offset_original="-05:00",
    subsec_original="123",
    gps_lat=(4.0, 36.0, 34.92),
    gps_lat_ref="N",
    gps_lon=(74.0, 4.0, 54.36),
    gps_lon_ref="W",
    gps_date="2024:03:05",
    gps_time=(15.0, 11.0, 12.5),
)


class _VideoTags:
    def __init__(self, tags: VideoTags | None) -> None:
        self.tags = tags
        self.calls: list[Path] = []

    async def read_video_tags(self, path: Path) -> VideoTags | None:
        self.calls.append(path)
        return self.tags


def _extract(path: Path, filename: str | None = None, *, video: VideoTags | None = None) -> ExtractedUploadMetadata:
    extractor = LocalUploadMetadataExtractor(video_tags=_VideoTags(video))
    return asyncio.run(extractor.extract(path, original_filename=filename or path.name, declared_mime_type=None))


def test_jpeg_exif_gives_capture_evidence_and_media_facts(tmp_path: Path) -> None:
    metadata = _extract(write_jpeg(tmp_path / "IMG_1.jpg", size=(64, 48), exif=CAMERA))
    assert metadata.mime_type == "image/jpeg"
    evidence = metadata.evidence
    assert evidence.filename == "IMG_1.jpg"
    assert (evidence.exif_datetime_original, evidence.exif_offset, evidence.exif_subsec) == (
        "2024:03:05 10:11:12",
        "-05:00",
        "123",
    )
    assert evidence.gps_datetime_utc == datetime(2024, 3, 5, 15, 11, 12, 500000, tzinfo=UTC)
    assert evidence.zone is None and evidence.mediastore_taken_ms is None
    assert (metadata.width, metadata.height, metadata.orientation) == (48, 64, 6)  # rotated 90°
    assert metadata.gps_lat == pytest.approx(4.6097, abs=1e-4) and metadata.gps_lon == pytest.approx(-74.0817, abs=1e-4)
    assert metadata.gps_lat == round(metadata.gps_lat, 6)
    assert (metadata.camera_make, metadata.camera_model) == ("Google", "Pixel 8 Pro")
    assert metadata.media_subtype == MediaSubtype.PHOTO and metadata.motion_video_bytes is None
    assert metadata.exif is not None and metadata.exif["Model"].startswith("Pixel")
    facts = metadata.facts()
    assert (facts.width, facts.height, facts.camera_make) == (48, 64, "Google")


def test_jpeg_without_exif_has_no_evidence_but_has_dimensions(tmp_path: Path) -> None:
    metadata = _extract(write_jpeg(tmp_path / "plain.jpg", size=(30, 20)))
    assert metadata.evidence.exif_datetime_original is None and metadata.evidence.gps_datetime_utc is None
    assert (metadata.width, metadata.height, metadata.orientation) == (30, 20, None)
    assert metadata.exif is None and metadata.camera_make is None


def test_heic_is_sniffed_and_read(tmp_path: Path) -> None:
    path = write_heic(
        tmp_path / "IMG_2.bin", size=(40, 30), exif=ExifSpec(make="Apple", datetime_original="2023:12:31 23:59:58")
    )
    metadata = _extract(path, "IMG_2.HEIC")
    assert metadata.mime_type == "image/heic"
    assert (metadata.width, metadata.height) == (40, 30)
    assert metadata.evidence.exif_datetime_original == "2023:12:31 23:59:58"
    assert metadata.camera_make == "Apple" and metadata.media_subtype == MediaSubtype.PHOTO


@pytest.mark.parametrize("layout", ["container", "microvideo", "samsung"])
def test_motion_photos_are_detected_with_their_video_length(tmp_path: Path, layout: str) -> None:
    path = write_motion_photo(tmp_path / "PXL_20240305_101112345.MP.jpg", layout=layout)
    metadata = _extract(path)
    assert metadata.media_subtype == MediaSubtype.MOTION_PHOTO
    size = path.stat().st_size
    if layout == "samsung":
        start = path.read_bytes().index(b"MotionPhoto_Data") + len(b"MotionPhoto_Data")
        assert metadata.motion_video_bytes == size - start
        assert path.read_bytes()[start + 4 : start + 8] == b"ftyp"
    else:
        assert metadata.motion_video_bytes == len(FAKE_MP4)


def test_xmp_motion_claim_without_a_trailing_mp4_is_ignored(tmp_path: Path) -> None:
    write_jpeg(tmp_path / "base.jpg")
    path = tmp_path / "fake.jpg"
    path.write_bytes(insert_xmp((tmp_path / "base.jpg").read_bytes(), google_motion_xmp(40)) + b"x" * 80)
    metadata = _extract(path)
    assert metadata.media_subtype == MediaSubtype.PHOTO and metadata.motion_video_bytes is None


def test_screenshots_and_panoramas(tmp_path: Path) -> None:
    assert _extract(write_png(tmp_path / "a.png", size=(1080, 2400))).media_subtype == MediaSubtype.SCREENSHOT
    assert _extract(write_png(tmp_path / "b.png", size=(500, 510))).media_subtype == MediaSubtype.PHOTO
    named = _extract(write_jpeg(tmp_path / "x.jpg"), "Screenshot_20240305-101112.jpg")
    assert named.media_subtype == MediaSubtype.SCREENSHOT
    assert _extract(write_jpeg(tmp_path / "y.jpg"), "Captura de pantalla.jpg").media_subtype == MediaSubtype.SCREENSHOT
    assert _extract(write_jpeg(tmp_path / "z.jpg"), "PANO_20240305_101112.jpg").media_subtype == MediaSubtype.PANORAMA


def test_video_tags_feed_evidence_and_facts(tmp_path: Path) -> None:
    path = tmp_path / "VID_1.mp4"
    path.write_bytes(ftyp_header(b"isom", b"mp41"))
    created = datetime(2024, 3, 5, 15, 11, 12, tzinfo=UTC)
    tags = VideoTags(creation_utc=created, offset_min=-300, duration_ms=4200, width=1080, height=1920, rotation=90)
    metadata = _extract(path, video=tags)
    assert metadata.mime_type == "video/mp4"
    assert (metadata.evidence.video_creation_utc, metadata.evidence.video_offset_min) == (created, -300)
    assert (metadata.width, metadata.height, metadata.duration_ms) == (1080, 1920, 4200)
    assert metadata.media_subtype == MediaSubtype.VIDEO
    recording = _extract(path, "Screen_Recording_20240305.mp4", video=None)
    assert recording.media_subtype == MediaSubtype.SCREEN_RECORDING and recording.duration_ms is None


def test_documents_get_no_media_facts(tmp_path: Path) -> None:
    path = tmp_path / "a.pdf"
    path.write_bytes(b"%PDF-1.7\n")
    metadata = _extract(path)
    assert metadata.mime_type == "application/pdf" and metadata.media_subtype is None and metadata.width is None


@pytest.mark.parametrize(
    ("header", "expected"),
    [
        (ftyp_header(b"heic", b"mif1", b"heic"), "image/heic"),
        (ftyp_header(b"heix"), "image/heic"),
        (ftyp_header(b"hevc"), "image/heic"),
        (ftyp_header(b"heim"), "image/heic"),
        (ftyp_header(b"heis"), "image/heic"),
        (ftyp_header(b"hevx"), "image/heic"),
        (ftyp_header(b"mif1", b"heic"), "image/heic"),
        (ftyp_header(b"mif1", b"mif1"), "image/heif"),
        (ftyp_header(b"msf1"), "image/heif"),
        (ftyp_header(b"avif", b"mif1"), "image/avif"),
        (ftyp_header(b"avis"), "image/avif"),
        (ftyp_header(b"qt  "), "video/quicktime"),
        (ftyp_header(b"isom", b"mp41"), "video/mp4"),
        (ftyp_header(b"mp42"), "video/mp4"),
        (ftyp_header(b"iso5"), "video/mp4"),
        (ftyp_header(b"M4V "), "video/mp4"),
        (ftyp_header(b"3gp4"), "video/3gpp"),
        (ftyp_header(b"3gp5"), "video/3gpp"),
        (b"\xff\xd8\xff\xe0", "image/jpeg"),
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"plain text", None),
    ],
)
def test_ftyp_brand_sniffing(header: bytes, expected: str | None) -> None:
    assert sniff_mime_type(header[:512]) == expected


def test_gps_datetime_parsing() -> None:
    assert gps_datetime_utc("2024:03:05", [23.0, 59.0, 59.9999999]) == datetime(
        2024, 3, 5, 23, 59, 59, 999999, tzinfo=UTC
    )
    assert gps_datetime_utc("2024:03:05", [25.0, 0.0, 0.0]) is None
    assert gps_datetime_utc("garbage", [1.0, 2.0, 3.0]) is None
    assert gps_datetime_utc("2024:03:05", None) is None


def test_heif_opener_is_registered() -> None:
    assert "HEIF" in metadata_module.open_formats()
