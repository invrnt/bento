from __future__ import annotations

from datetime import UTC, date, datetime, timedelta
from typing import Any

import pytest

from bento.domain.errors import ValidationFailedError
from bento.domain.photo_time import (
    CaptureEvidence,
    CaptureSource,
    CaptureTime,
    FilenameDate,
    format_taken_local,
    parse_filename_datetime,
    resolve_capture_time,
    shift_capture_time,
    user_capture_time,
)

UPLOADED = datetime(2026, 11, 29, 12, 0, tzinfo=UTC)
S = CaptureSource


def _utc(*parts: int) -> datetime:
    return datetime(*parts, tzinfo=UTC)


def _ms(instant: datetime) -> int:
    return int(instant.timestamp() * 1000)


# (id, evidence kwargs, taken_at, offset_min, taken_local, source)
RESOLVE_CASES: list[tuple[str, dict[str, Any], datetime, int | None, str, CaptureSource]] = [
    # priority 2: EXIF + OffsetTimeOriginal
    (
        "exif-offset-plus",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "+05:00"},
        _utc(2024, 6, 15, 5),
        300,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-offset-minus",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "-03:00"},
        _utc(2024, 6, 15, 13),
        -180,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-offset-z",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "Z"},
        _utc(2024, 6, 15, 10),
        0,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-trailing-nul",
        {"exif_datetime_original": "2024:06:15 10:00:00\x00", "exif_offset": "+05:00\x00 "},
        _utc(2024, 6, 15, 5),
        300,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-trailing-spaces",
        {"exif_datetime_original": " 2024:06:15 10:00:00  ", "exif_offset": " -05:00 "},
        _utc(2024, 6, 15, 15),
        -300,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-subsec-3",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "+05:00", "exif_subsec": "123"},
        datetime(2024, 6, 15, 5, 0, 0, 123000, tzinfo=UTC),
        300,
        "2024-06-15T10:00:00.123000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-subsec-1",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "Z", "exif_subsec": "5\x00"},
        datetime(2024, 6, 15, 10, 0, 0, 500000, tzinfo=UTC),
        0,
        "2024-06-15T10:00:00.500000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-subsec-garbage",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "Z", "exif_subsec": "ab"},
        _utc(2024, 6, 15, 10),
        0,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-offset-plus-14",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "+14:00"},
        _utc(2024, 6, 14, 20),
        840,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-offset-minus-14",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "-14:00"},
        _utc(2024, 6, 16, 0),
        -840,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-offset-india",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "+05:30"},
        _utc(2024, 6, 15, 4, 30),
        330,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-offset-nepal-compact",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "+0545"},
        _utc(2024, 6, 15, 4, 15),
        345,
        "2024-06-15T10:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-offset-beyond-14-falls-to-zone",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "+14:15", "zone": "America/Bogota"},
        _utc(2024, 6, 15, 15),
        -300,
        "2024-06-15T10:00:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-offset-garbage-no-zone",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "garbage"},
        _utc(2024, 6, 15, 10),
        None,
        "2024-06-15T10:00:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-offset-bad-minutes",
        {"exif_datetime_original": "2024:06:15 10:00:00", "exif_offset": "+05:75"},
        _utc(2024, 6, 15, 10),
        None,
        "2024-06-15T10:00:00.000000",
        S.EXIF_ZONE,
    ),
    # priority 3: EXIF local + MediaStore instant
    (
        "exif-mediastore-bogota",
        {"exif_datetime_original": "2024:06:15 10:00:00", "mediastore_taken_ms": _ms(_utc(2024, 6, 15, 15, 0, 3))},
        _utc(2024, 6, 15, 15, 0, 3),
        -300,
        "2024-06-15T10:00:03.000000",
        S.EXIF_MEDIASTORE,
    ),
    (
        "exif-mediastore-rounds-15",
        {"exif_datetime_original": "2024:06:15 10:00:00", "mediastore_taken_ms": _ms(_utc(2024, 6, 15, 4, 37))},
        _utc(2024, 6, 15, 4, 37),
        330,
        "2024-06-15T10:07:00.000000",
        S.EXIF_MEDIASTORE,
    ),
    (
        "exif-mediastore-plus-14-edge",
        {"exif_datetime_original": "2024:06:15 10:00:00", "mediastore_taken_ms": _ms(_utc(2024, 6, 14, 20))},
        _utc(2024, 6, 14, 20),
        840,
        "2024-06-15T10:00:00.000000",
        S.EXIF_MEDIASTORE,
    ),
    (
        "exif-mediastore-out-of-range-falls-to-zone",
        {
            "exif_datetime_original": "2024:06:15 10:00:00",
            "mediastore_taken_ms": _ms(_utc(2024, 6, 14, 19)),
            "zone": "Europe/Madrid",
        },
        _utc(2024, 6, 15, 8),
        120,
        "2024-06-15T10:00:00.000000",
        S.EXIF_ZONE,
    ),
    # priority 4: EXIF local + GPS UTC
    (
        "exif-gps",
        {"exif_datetime_original": "2024:06:15 22:00:00", "gps_datetime_utc": _utc(2024, 6, 15, 20, 7)},
        _utc(2024, 6, 15, 20, 7),
        120,
        "2024-06-15T22:07:00.000000",
        S.EXIF_GPS,
    ),
    (
        "exif-mediastore-bad-then-gps",
        {
            "exif_datetime_original": "2024:06:15 22:00:00",
            "mediastore_taken_ms": _ms(_utc(2024, 6, 1)),
            "gps_datetime_utc": _utc(2024, 6, 16, 1),
        },
        _utc(2024, 6, 16, 1),
        -180,
        "2024-06-15T22:00:00.000000",
        S.EXIF_GPS,
    ),
    (
        "exif-gps-out-of-range-no-zone",
        {"exif_datetime_original": "2024:06:15 22:00:00", "gps_datetime_utc": _utc(2024, 6, 17)},
        _utc(2024, 6, 15, 22),
        None,
        "2024-06-15T22:00:00.000000",
        S.EXIF_ZONE,
    ),
    # priority 5: EXIF local in the device zone (DST-aware)
    (
        "exif-zone-madrid-summer",
        {"exif_datetime_original": "2024:07:01 12:00:00", "zone": "Europe/Madrid"},
        _utc(2024, 7, 1, 10),
        120,
        "2024-07-01T12:00:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-madrid-winter",
        {"exif_datetime_original": "2024:01:15 12:00:00", "zone": "Europe/Madrid"},
        _utc(2024, 1, 15, 11),
        60,
        "2024-01-15T12:00:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-madrid-gap",
        {"exif_datetime_original": "2024:03:31 02:30:00", "zone": "Europe/Madrid"},
        _utc(2024, 3, 31, 1, 30),
        60,
        "2024-03-31T02:30:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-madrid-after-spring",
        {"exif_datetime_original": "2024:03:31 03:00:00", "zone": "Europe/Madrid"},
        _utc(2024, 3, 31, 1),
        120,
        "2024-03-31T03:00:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-madrid-ambiguous",
        {"exif_datetime_original": "2024:10:27 02:30:00", "zone": "Europe/Madrid"},
        _utc(2024, 10, 27, 0, 30),
        120,
        "2024-10-27T02:30:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-ny-gap",
        {"exif_datetime_original": "2024:03:10 02:30:00", "zone": "America/New_York"},
        _utc(2024, 3, 10, 7, 30),
        -300,
        "2024-03-10T02:30:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-ny-after-spring",
        {"exif_datetime_original": "2024:03:10 03:00:00", "zone": "America/New_York"},
        _utc(2024, 3, 10, 7),
        -240,
        "2024-03-10T03:00:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-ny-ambiguous",
        {"exif_datetime_original": "2024:11:03 01:30:00", "zone": "America/New_York"},
        _utc(2024, 11, 3, 5, 30),
        -240,
        "2024-11-03T01:30:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-ny-after-fall",
        {"exif_datetime_original": "2024:11:03 02:00:00", "zone": "America/New_York"},
        _utc(2024, 11, 3, 7),
        -300,
        "2024-11-03T02:00:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-bogota-evening",
        {"exif_datetime_original": "2024:06:15 21:30:00", "zone": "America/Bogota"},
        _utc(2024, 6, 16, 2, 30),
        -300,
        "2024-06-15T21:30:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-dashes",
        {"exif_datetime_original": "2024-06-15 21:30:00", "zone": "America/Bogota"},
        _utc(2024, 6, 16, 2, 30),
        -300,
        "2024-06-15T21:30:00.000000",
        S.EXIF_ZONE,
    ),
    (
        "exif-zone-invalid-zone",
        {"exif_datetime_original": "2024:06:15 21:30:00", "zone": "Mars/Olympus"},
        _utc(2024, 6, 15, 21, 30),
        None,
        "2024-06-15T21:30:00.000000",
        S.EXIF_ZONE,
    ),
    # priority 6: video tags
    (
        "video-tag-offset",
        {"video_creation_utc": _utc(2024, 6, 16, 2, 30), "video_offset_min": -300},
        _utc(2024, 6, 16, 2, 30),
        -300,
        "2024-06-15T21:30:00.000000",
        S.VIDEO_TAG,
    ),
    (
        "video-utc-zone-madrid",
        {"video_creation_utc": _utc(2024, 7, 1, 10), "zone": "Europe/Madrid"},
        _utc(2024, 7, 1, 10),
        120,
        "2024-07-01T12:00:00.000000",
        S.VIDEO_TAG,
    ),
    (
        "video-invalid-offset-uses-zone",
        {"video_creation_utc": _utc(2024, 1, 15, 17), "video_offset_min": 900, "zone": "America/New_York"},
        _utc(2024, 1, 15, 17),
        -300,
        "2024-01-15T12:00:00.000000",
        S.VIDEO_TAG,
    ),
    (
        "video-no-zone",
        {"video_creation_utc": _utc(2024, 1, 15, 17)},
        _utc(2024, 1, 15, 17),
        None,
        "2024-01-15T17:00:00.000000",
        S.VIDEO_TAG,
    ),
    (
        "video-sentinel-1970",
        {"video_creation_utc": _utc(1970, 1, 1), "mediastore_taken_ms": _ms(_utc(2024, 1, 15, 17))},
        _utc(2024, 1, 15, 17),
        None,
        "2024-01-15T17:00:00.000000",
        S.MEDIASTORE,
    ),
    # priority 7: MediaStore only
    (
        "mediastore-ny-winter",
        {"mediastore_taken_ms": _ms(_utc(2024, 1, 15, 17)), "zone": "America/New_York"},
        _utc(2024, 1, 15, 17),
        -300,
        "2024-01-15T12:00:00.000000",
        S.MEDIASTORE,
    ),
    (
        "mediastore-bogota-evening",
        {"mediastore_taken_ms": _ms(_utc(2024, 6, 16, 2, 30)), "zone": "America/Bogota"},
        _utc(2024, 6, 16, 2, 30),
        -300,
        "2024-06-15T21:30:00.000000",
        S.MEDIASTORE,
    ),
    (
        "mediastore-ms-precision",
        {"mediastore_taken_ms": _ms(_utc(2024, 1, 15, 17)) + 250},
        datetime(2024, 1, 15, 17, 0, 0, 250000, tzinfo=UTC),
        None,
        "2024-01-15T17:00:00.250000",
        S.MEDIASTORE,
    ),
    ("mediastore-zero-sentinel", {"mediastore_taken_ms": 0}, UPLOADED, None, "2026-11-29T12:00:00.000000", S.UPLOAD),
    (
        "mediastore-future-falls-to-filename",
        {"mediastore_taken_ms": _ms(UPLOADED + timedelta(days=3)), "filename": "IMG_20240615_103045.jpg"},
        _utc(2024, 6, 15, 10, 30, 45),
        None,
        "2024-06-15T10:30:45.000000",
        S.FILENAME,
    ),
    # sentinels on EXIF
    (
        "exif-all-zero",
        {"exif_datetime_original": "0000:00:00 00:00:00", "mediastore_taken_ms": _ms(_utc(2024, 1, 15, 17))},
        _utc(2024, 1, 15, 17),
        None,
        "2024-01-15T17:00:00.000000",
        S.MEDIASTORE,
    ),
    (
        "exif-before-1990",
        {
            "exif_datetime_original": "1985:01:01 00:00:00",
            "exif_offset": "+01:00",
            "filename": "IMG_20240101_101010.jpg",
        },
        _utc(2024, 1, 1, 10, 10, 10),
        None,
        "2024-01-01T10:10:10.000000",
        S.FILENAME,
    ),
    (
        "exif-blank",
        {"exif_datetime_original": "    :  :     :  :  "},
        UPLOADED,
        None,
        "2026-11-29T12:00:00.000000",
        S.UPLOAD,
    ),
    (
        "exif-future",
        {"exif_datetime_original": "2027:06:01 10:00:00", "exif_offset": "Z"},
        UPLOADED,
        None,
        "2026-11-29T12:00:00.000000",
        S.UPLOAD,
    ),
    (
        "exif-within-one-day",
        {"exif_datetime_original": "2026:11:30 11:00:00", "exif_offset": "Z"},
        _utc(2026, 11, 30, 11),
        0,
        "2026-11-30T11:00:00.000000",
        S.EXIF_OFFSET,
    ),
    (
        "exif-invalid-date",
        {"exif_datetime_original": "2024:02:30 10:00:00", "zone": "America/Bogota"},
        UPLOADED,
        -300,
        "2026-11-29T07:00:00.000000",
        S.UPLOAD,
    ),
    # priority 8: file names
    (
        "filename-pxl-utc",
        {"filename": "PXL_20240615_023045123.jpg", "zone": "America/Bogota"},
        datetime(2024, 6, 15, 2, 30, 45, 123000, tzinfo=UTC),
        -300,
        "2024-06-14T21:30:45.123000",
        S.FILENAME,
    ),
    (
        "filename-pxl-mp",
        {"filename": "PXL_20240615_023045123.MP.jpg"},
        datetime(2024, 6, 15, 2, 30, 45, 123000, tzinfo=UTC),
        None,
        "2024-06-15T02:30:45.123000",
        S.FILENAME,
    ),
    (
        "filename-img-madrid",
        {"filename": "IMG_20240615_103045.jpg", "zone": "Europe/Madrid"},
        _utc(2024, 6, 15, 8, 30, 45),
        120,
        "2024-06-15T10:30:45.000000",
        S.FILENAME,
    ),
    (
        "filename-whatsapp-noon",
        {"filename": "IMG-20240615-WA0003.jpg", "zone": "America/Bogota"},
        _utc(2024, 6, 15, 17),
        -300,
        "2024-06-15T12:00:00.000000",
        S.FILENAME,
    ),
    (
        "filename-before-1990",
        {"filename": "IMG_19800101_101010.jpg"},
        UPLOADED,
        None,
        "2026-11-29T12:00:00.000000",
        S.UPLOAD,
    ),
    (
        "filename-future",
        {"filename": "IMG_20300101_101010.jpg", "file_mtime": _utc(2024, 1, 1)},
        _utc(2024, 1, 1),
        None,
        "2024-01-01T00:00:00.000000",
        S.FILE_MTIME,
    ),
    # priority 9: file mtime
    (
        "mtime-accepted",
        {"file_mtime": UPLOADED - timedelta(days=1), "zone": "America/Bogota"},
        UPLOADED - timedelta(days=1),
        -300,
        "2026-11-28T07:00:00.000000",
        S.FILE_MTIME,
    ),
    (
        "mtime-fresh-copy",
        {"file_mtime": UPLOADED - timedelta(seconds=30)},
        UPLOADED,
        None,
        "2026-11-29T12:00:00.000000",
        S.UPLOAD,
    ),
    (
        "mtime-exactly-60s",
        {"file_mtime": UPLOADED - timedelta(seconds=60)},
        UPLOADED,
        None,
        "2026-11-29T12:00:00.000000",
        S.UPLOAD,
    ),
    (
        "mtime-61s",
        {"file_mtime": UPLOADED - timedelta(seconds=61)},
        UPLOADED - timedelta(seconds=61),
        None,
        "2026-11-29T11:58:59.000000",
        S.FILE_MTIME,
    ),
    (
        "mtime-future",
        {"file_mtime": UPLOADED + timedelta(days=5)},
        UPLOADED,
        None,
        "2026-11-29T12:00:00.000000",
        S.UPLOAD,
    ),
    ("mtime-before-1990", {"file_mtime": _utc(1980, 1, 1)}, UPLOADED, None, "2026-11-29T12:00:00.000000", S.UPLOAD),
    # priority 10: upload
    ("upload-bogota", {"zone": "America/Bogota"}, UPLOADED, -300, "2026-11-29T07:00:00.000000", S.UPLOAD),
    ("upload-no-zone", {}, UPLOADED, None, "2026-11-29T12:00:00.000000", S.UPLOAD),
    ("upload-madrid-winter", {"zone": "Europe/Madrid"}, UPLOADED, 60, "2026-11-29T13:00:00.000000", S.UPLOAD),
]


@pytest.mark.parametrize(
    ("evidence", "taken_at", "offset_min", "taken_local", "source"),
    [case[1:] for case in RESOLVE_CASES],
    ids=[case[0] for case in RESOLVE_CASES],
)
def test_resolve_capture_time(
    evidence: dict[str, Any], taken_at: datetime, offset_min: int | None, taken_local: str, source: CaptureSource
) -> None:
    kwargs = {"filename": "photo.jpg", "uploaded_at": UPLOADED, **evidence}
    result = resolve_capture_time(CaptureEvidence(**kwargs))
    assert result == CaptureTime(taken_at=taken_at, offset_min=offset_min, taken_local=taken_local, source=source)
    assert result.taken_at.utcoffset() == timedelta(0)
    assert len(result.taken_local) == 26
    local = datetime.fromisoformat(result.taken_local)
    assert local == result.taken_at.replace(tzinfo=None) + timedelta(minutes=result.offset_min or 0)


def test_bogota_evening_photo_keeps_its_local_day() -> None:
    evidence = CaptureEvidence(
        filename="IMG_20240615_213000.jpg",
        uploaded_at=UPLOADED,
        zone="America/Bogota",
        exif_datetime_original="2024:06:15 21:30:00",
    )
    result = resolve_capture_time(evidence)
    assert result.taken_at.date() == date(2024, 6, 16)
    assert result.local_date == date(2024, 6, 15)


def test_naive_uploaded_at_is_treated_as_utc() -> None:
    result = resolve_capture_time(CaptureEvidence(filename="a.jpg", uploaded_at=datetime(2026, 1, 1, 9)))
    assert result.taken_at == _utc(2026, 1, 1, 9)


# (filename, value, is_utc, date_only)
FILENAME_CASES: list[tuple[str, datetime, bool, bool]] = [
    ("IMG_20240615_103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("VID_20240615_103045.mp4", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("IMG_20240615_103045~2.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("IMG_20240615_103045(1).jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("IMG_20240615_103045 (1).jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("IMG_20240615_103045_edited.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("IMG_20240615_103045_1.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("img_20240615_103045.JPG", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("DCIM/Camera/IMG_20240615_103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("C:\\Fotos\\IMG_20240615_103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("PANO_20240615_103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("MVIMG_20240615_103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("BURST_20240615_103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("00000IMG_00000_BURST20240615103045_COVER.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("PXL_20240615_103045123.jpg", datetime(2024, 6, 15, 10, 30, 45, 123000, tzinfo=UTC), True, False),
    ("PXL_20240615_103045123.MP.jpg", datetime(2024, 6, 15, 10, 30, 45, 123000, tzinfo=UTC), True, False),
    ("PXL_20240615_103045123~2.jpg", datetime(2024, 6, 15, 10, 30, 45, 123000, tzinfo=UTC), True, False),
    ("PXL_20240615_103045123.NIGHT.jpg", datetime(2024, 6, 15, 10, 30, 45, 123000, tzinfo=UTC), True, False),
    ("PXL_20240615_103045123_edited.jpg", datetime(2024, 6, 15, 10, 30, 45, 123000, tzinfo=UTC), True, False),
    ("20240615_103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("20240615_103045(0).jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("20240615_103045~3.mp4", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("Screenshot_20240615-103045.png", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("Screenshot_20240615-103045_Chrome.png", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("Screenshot_20240615_103045.png", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("Screenshot_2024-06-15-10-30-45.png", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("Screenshot_2024-06-15-10-30-45-123_com.whatsapp.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("IMG-20240615-WA0003.jpg", datetime(2024, 6, 15, 12, 0), False, True),
    ("VID-20240615-WA0003.mp4", datetime(2024, 6, 15, 12, 0), False, True),
    ("IMG-20240615-WA0003~2.jpg", datetime(2024, 6, 15, 12, 0), False, True),
    ("IMG-20240615-WA0003(1).jpg", datetime(2024, 6, 15, 12, 0), False, True),
    ("signal-2024-06-15-103045.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("signal-2024-06-15-10-30-45-123.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
    ("signal-2024-06-15-103045_001.jpg", datetime(2024, 6, 15, 10, 30, 45), False, False),
]


@pytest.mark.parametrize(
    ("filename", "value", "is_utc", "date_only"), FILENAME_CASES, ids=[c[0] for c in FILENAME_CASES]
)
def test_parse_filename_datetime(filename: str, value: datetime, is_utc: bool, date_only: bool) -> None:
    assert parse_filename_datetime(filename) == FilenameDate(value=value, is_utc=is_utc, date_only=date_only)


@pytest.mark.parametrize(
    "filename",
    [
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
    ],
)
def test_parse_filename_datetime_rejects(filename: str) -> None:
    assert parse_filename_datetime(filename) is None


def test_capture_source_rank_and_estimated() -> None:
    assert [source.rank for source in CaptureSource] == list(range(10))
    assert S.USER.rank == 0 and S.UPLOAD.rank == 9
    assert S.EXIF_OFFSET.rank < S.EXIF_MEDIASTORE.rank < S.EXIF_GPS.rank < S.EXIF_ZONE.rank
    assert {source for source in CaptureSource if source.estimated} == {S.FILENAME, S.FILE_MTIME, S.UPLOAD}


@pytest.mark.parametrize(
    ("local", "expected"),
    [
        (datetime(2024, 6, 15, 10, 30, 45), "2024-06-15T10:30:45.000000"),
        (datetime(2024, 6, 15, 10, 30, 45, 7), "2024-06-15T10:30:45.000007"),
        (datetime(999, 1, 2, 3, 4, 5), "0999-01-02T03:04:05.000000"),
    ],
)
def test_format_taken_local(local: datetime, expected: str) -> None:
    assert format_taken_local(local) == expected
    assert len(expected) == 26


def test_format_taken_local_rejects_aware() -> None:
    with pytest.raises(ValueError, match="naive wall time"):
        format_taken_local(_utc(2024, 1, 1))


@pytest.mark.parametrize(
    ("local", "offset", "taken_at"),
    [
        (datetime(2024, 6, 15, 21, 30), -300, _utc(2024, 6, 16, 2, 30)),
        (datetime(2024, 6, 15, 21, 30), 840, _utc(2024, 6, 15, 7, 30)),
        (datetime(2024, 6, 15, 21, 30), -840, _utc(2024, 6, 16, 11, 30)),
        (datetime(2024, 6, 15, 21, 30), None, _utc(2024, 6, 15, 21, 30)),
    ],
)
def test_user_capture_time(local: datetime, offset: int | None, taken_at: datetime) -> None:
    result = user_capture_time(local, offset)
    assert result == CaptureTime(
        taken_at=taken_at, offset_min=offset, taken_local=format_taken_local(local), source=S.USER
    )
    assert result.local_date == date(2024, 6, 15)


@pytest.mark.parametrize("offset", [841, -841, 24 * 60])
def test_user_capture_time_rejects_offset_out_of_range(offset: int) -> None:
    with pytest.raises(ValidationFailedError):
        user_capture_time(datetime(2024, 6, 15, 21, 30), offset)


def test_user_capture_time_rejects_aware() -> None:
    with pytest.raises(ValidationFailedError):
        user_capture_time(_utc(2024, 6, 15, 21, 30), 0)


@pytest.mark.parametrize(
    ("delta", "taken_local", "taken_at"),
    [
        (timedelta(hours=3), "2024-06-16T00:30:00.000000", _utc(2024, 6, 16, 5, 30)),
        (timedelta(hours=-22), "2024-06-14T23:30:00.000000", _utc(2024, 6, 15, 4, 30)),
        (timedelta(days=365), "2025-06-15T21:30:00.000000", _utc(2025, 6, 16, 2, 30)),
        (timedelta(0), "2024-06-15T21:30:00.000000", _utc(2024, 6, 16, 2, 30)),
    ],
)
def test_shift_capture_time_across_midnight(delta: timedelta, taken_local: str, taken_at: datetime) -> None:
    current = resolve_capture_time(
        CaptureEvidence(
            filename="a.jpg", uploaded_at=UPLOADED, exif_datetime_original="2024:06:15 21:30:00", exif_offset="-05:00"
        )
    )
    shifted = shift_capture_time(current, delta)
    assert shifted == CaptureTime(taken_at=taken_at, offset_min=-300, taken_local=taken_local, source=S.USER)


def test_shift_without_offset_keeps_local_equal_to_utc() -> None:
    current = user_capture_time(datetime(2024, 12, 31, 23, 0), None)
    shifted = shift_capture_time(current, timedelta(hours=2))
    assert shifted.taken_local == "2025-01-01T01:00:00.000000"
    assert shifted.taken_at == _utc(2025, 1, 1, 1)
    assert shifted.offset_min is None
    assert shifted.local_date == date(2025, 1, 1)
