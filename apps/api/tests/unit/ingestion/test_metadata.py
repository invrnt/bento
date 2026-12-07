from __future__ import annotations

import asyncio
import hashlib

import pytest

from bento.adapters.media.metadata import LocalUploadMetadataExtractor
from bento.domain.filenames import MAX_FILENAME_BYTES, sanitize_filename


def test_sanitize_filename_removes_paths_controls_and_reserved_names() -> None:
    assert sanitize_filename("../camera/photo.jpg") == "photo.jpg"
    assert sanitize_filename("bad\x00name.pdf") == "badname.pdf"
    assert sanitize_filename("CON.txt") == "_CON.txt"
    assert sanitize_filename("...") == "upload"


def _utf8(name: str) -> int:
    return len(name.encode("utf-8"))


@pytest.mark.parametrize(
    ("stem_char", "suffix"),
    [
        ("a", ".pdf"),
        ("é", ".pdf"),
        ("ñ", ".tar.gz"),
        ("😀", ".jpg"),
        ("😀", ".tar.gz"),
        ("中", ".backup.tar.zst"),
    ],
)
def test_sanitize_filename_caps_long_names_at_255_utf8_bytes_keeping_the_suffix(stem_char: str, suffix: str) -> None:
    result = sanitize_filename(stem_char * 300 + suffix)

    assert result.endswith(suffix)
    assert set(result.removesuffix(suffix)) == {stem_char}
    assert _utf8(result) <= MAX_FILENAME_BYTES
    assert _utf8(result) > MAX_FILENAME_BYTES - _utf8(stem_char)


@pytest.mark.parametrize(
    "name", ["a" * 251 + ".pdf", "é" * 125 + "a.pdf", "😀" * 62 + "aaa.jpg", "ñ" * 124 + ".tar.gz"]
)
def test_sanitize_filename_keeps_names_at_the_byte_limit_unchanged(name: str) -> None:
    assert _utf8(name) == MAX_FILENAME_BYTES
    assert sanitize_filename(name) == name


def test_sanitize_filename_cuts_one_byte_over_the_limit_at_a_character_boundary() -> None:
    assert sanitize_filename("é" * 126 + ".pdf") == "é" * 125 + ".pdf"
    assert sanitize_filename("a" * 252 + ".pdf") == "a" * 251 + ".pdf"
    assert sanitize_filename("a" + "😀" * 63 + ".jpg") == "a" + "😀" * 62 + ".jpg"


def test_sanitize_filename_cuts_names_without_a_suffix() -> None:
    assert sanitize_filename("a" * 300) == "a" * 255
    assert sanitize_filename("😀" * 100) == "😀" * 63


def test_sanitize_filename_drops_leading_suffixes_that_leave_no_room_for_the_stem() -> None:
    long_part = "x" * 260
    assert sanitize_filename(f"photo.{long_part}.jpg") == "photo." + "x" * 245 + ".jpg"
    result = sanitize_filename(f"photo.{long_part}")
    assert result == f"photo.{long_part}"[:255]


def test_sanitize_filename_does_not_split_combining_marks_or_emoji_sequences() -> None:
    accented = "e\u0301" * 200 + ".txt"
    result = sanitize_filename(accented)
    assert result.endswith(".txt")
    assert result.removesuffix(".txt") == "e\u0301" * (len(result.removesuffix(".txt")) // 2)
    assert _utf8(result) <= MAX_FILENAME_BYTES

    family = "\U0001f468\u200d\U0001f469\u200d\U0001f467"
    result = sanitize_filename(family * 20 + ".png")
    assert result.endswith(".png")
    stem = result.removesuffix(".png")
    assert stem == family * (len(stem) // len(family))
    assert _utf8(result) <= MAX_FILENAME_BYTES


def test_sanitize_filename_keeps_the_reserved_name_prefix_within_the_limit() -> None:
    result = sanitize_filename("CON." + "a" * 300 + ".txt")
    assert result.startswith("_CON.")
    assert result.endswith(".txt")
    assert _utf8(result) == MAX_FILENAME_BYTES

    # Cutting the stem would turn it into a reserved name, so it gets the prefix too.
    assert sanitize_filename("CONxyz." + "a" * 251) == "_CO." + "a" * 251


def test_extract_upload_metadata_sniffs_pdf_and_computes_sha(tmp_path) -> None:
    async def scenario() -> None:
        content = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n"
        source = tmp_path / "upload.tmp"
        source.write_bytes(content)

        metadata = await LocalUploadMetadataExtractor().extract(
            source,
            original_filename="../scan.bin",
            declared_mime_type="application/octet-stream",
        )

        assert metadata.filename == "scan.bin"
        assert metadata.mime_type == "application/pdf"
        assert metadata.size_bytes == len(content)
        assert metadata.sha256 == hashlib.sha256(content).hexdigest()
        assert metadata.exif is None

    asyncio.run(scenario())


def test_extract_upload_metadata_reads_camera_date_from_exif_sub_ifd(tmp_path) -> None:
    from dataclasses import replace
    from datetime import UTC, datetime

    from PIL import ExifTags, Image

    from bento.domain.photo_time import resolve_capture_time

    async def scenario() -> None:
        exif = Image.Exif()
        exif[ExifTags.Base.DateTime] = "2024:05:01 10:00:00"
        exif.get_ifd(ExifTags.IFD.Exif)[ExifTags.Base.DateTimeOriginal] = "2019:03:14 15:09:26"
        exif.get_ifd(ExifTags.IFD.Exif)[ExifTags.Base.ExposureTime] = 0.01
        source = tmp_path / "photo.jpg"
        Image.new("RGB", (8, 8), "red").save(source, exif=exif)

        metadata = await LocalUploadMetadataExtractor().extract(
            source, original_filename="photo.jpg", declared_mime_type="image/jpeg"
        )

        assert metadata.evidence.exif_datetime_original == "2019:03:14 15:09:26"
        uploaded = replace(metadata.evidence, uploaded_at=datetime(2026, 1, 1, tzinfo=UTC), zone="UTC")
        capture = resolve_capture_time(uploaded)
        assert capture.taken_local.startswith("2019-03-14T15:09:26")
        assert capture.taken_at == datetime(2019, 3, 14, 15, 9, 26, tzinfo=UTC)
        assert metadata.exif is not None
        assert metadata.exif["DateTimeOriginal"] == "2019:03:14 15:09:26"
        assert "ExposureTime" in metadata.exif
        assert "ExifOffset" not in metadata.exif

    asyncio.run(scenario())


def test_extract_upload_metadata_reads_gps_ifd_and_rationals_as_numbers(tmp_path) -> None:
    from fractions import Fraction

    from PIL import ExifTags, Image
    from PIL.TiffImagePlugin import IFDRational

    from bento.domain.exif import summarize_exif

    async def scenario() -> None:
        exif = Image.Exif()
        exif[ExifTags.Base.Make] = "Canon"
        exif.get_ifd(ExifTags.IFD.Exif)[ExifTags.Base.FNumber] = IFDRational(Fraction(28, 10))
        gps = exif.get_ifd(ExifTags.IFD.GPSInfo)
        gps[ExifTags.GPS.GPSLatitudeRef] = "S"
        gps[ExifTags.GPS.GPSLatitude] = (IFDRational(33), IFDRational(52), IFDRational(0))
        gps[ExifTags.GPS.GPSLongitudeRef] = "E"
        gps[ExifTags.GPS.GPSLongitude] = (IFDRational(151), IFDRational(12), IFDRational(36))
        source = tmp_path / "gps.jpg"
        Image.new("RGB", (8, 8), "blue").save(source, exif=exif)

        metadata = await LocalUploadMetadataExtractor().extract(
            source, original_filename="gps.jpg", declared_mime_type="image/jpeg"
        )
        assert metadata.exif is not None
        assert metadata.exif["FNumber"] == 2.8
        assert "GPSInfo" not in metadata.exif
        summary = summarize_exif(metadata.exif)
        assert summary is not None
        assert summary.camera_make == "Canon"
        assert summary.latitude == -33.866667
        assert summary.longitude == 151.21

    asyncio.run(scenario())
