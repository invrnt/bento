"""Capture-time resolution for photos and videos (pure, stdlib only).

Priority order follows `docs/design/photo-backup.md` §4; the person's edit
(priority 1) is `user_capture_time` / `shift_capture_time`.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from datetime import UTC, date, datetime, timedelta
from enum import StrEnum
from pathlib import PurePosixPath
from zoneinfo import ZoneInfo

from bento.domain.errors import ValidationFailedError

MAX_OFFSET_MIN = 14 * 60
MIN_PLAUSIBLE_YEAR = 1990
FUTURE_TOLERANCE = timedelta(days=1)
MTIME_FRESH_COPY_WINDOW = timedelta(seconds=60)
_DERIVED_OFFSET_STEP_S = 15 * 60
_MAX_PARSED_YEAR = 9000


class CaptureSource(StrEnum):
    USER = "user"
    EXIF_OFFSET = "exif_offset"
    EXIF_MEDIASTORE = "exif_mediastore"
    EXIF_GPS = "exif_gps"
    EXIF_ZONE = "exif_zone"
    VIDEO_TAG = "video_tag"
    MEDIASTORE = "mediastore"
    FILENAME = "filename"
    FILE_MTIME = "file_mtime"
    UPLOAD = "upload"

    @property
    def estimated(self) -> bool:
        return self in _ESTIMATED

    @property
    def rank(self) -> int:
        return _RANKS[self]


_ESTIMATED = frozenset({CaptureSource.FILENAME, CaptureSource.FILE_MTIME, CaptureSource.UPLOAD})
_RANKS = {source: index for index, source in enumerate(CaptureSource)}


@dataclass(frozen=True, slots=True)
class CaptureEvidence:
    filename: str
    uploaded_at: datetime
    zone: str | None = None
    exif_datetime_original: str | None = None
    exif_offset: str | None = None
    exif_subsec: str | None = None
    gps_datetime_utc: datetime | None = None
    video_creation_utc: datetime | None = None
    video_offset_min: int | None = None
    mediastore_taken_ms: int | None = None
    file_mtime: datetime | None = None


@dataclass(frozen=True, slots=True)
class CaptureTime:
    taken_at: datetime
    offset_min: int | None
    taken_local: str
    source: CaptureSource

    @property
    def local_date(self) -> date:
        return date.fromisoformat(self.taken_local[:10])


@dataclass(frozen=True, slots=True)
class FilenameDate:
    value: datetime
    is_utc: bool
    date_only: bool


def format_taken_local(local: datetime) -> str:
    if local.tzinfo is not None:
        raise ValueError("taken_local must be a naive wall time")
    return f"{local.year:04d}-{local:%m-%dT%H:%M:%S}.{local.microsecond:06d}"


def user_capture_time(taken_local: datetime, offset_min: int | None) -> CaptureTime:
    if taken_local.tzinfo is not None:
        raise ValidationFailedError("Capture time must be a local wall time")
    if offset_min is not None and not _offset_ok(offset_min):
        raise ValidationFailedError("Capture offset must be within ±14 h")
    return _from_local(taken_local, offset_min, CaptureSource.USER)


def shift_capture_time(current: CaptureTime, delta: timedelta) -> CaptureTime:
    local = datetime.fromisoformat(current.taken_local) + delta
    return CaptureTime(
        taken_at=_utc(current.taken_at) + delta,
        offset_min=current.offset_min,
        taken_local=format_taken_local(local),
        source=CaptureSource.USER,
    )


def resolve_capture_time(evidence: CaptureEvidence) -> CaptureTime:
    uploaded_at = _utc(evidence.uploaded_at)
    zone = _zone(evidence.zone)

    def plausible(instant: datetime) -> bool:
        return instant.year >= MIN_PLAUSIBLE_YEAR and instant <= uploaded_at + FUTURE_TOLERANCE

    exif_local = _parse_exif_datetime(evidence.exif_datetime_original, evidence.exif_subsec)
    if exif_local is not None and exif_local.year >= MIN_PLAUSIBLE_YEAR:
        exif_offset = _parse_exif_offset(evidence.exif_offset)
        if exif_offset is not None:
            capture = _from_local(exif_local, exif_offset, CaptureSource.EXIF_OFFSET)
            if plausible(capture.taken_at):
                return capture
        derived_from = (
            (_from_ms(evidence.mediastore_taken_ms), CaptureSource.EXIF_MEDIASTORE),
            (evidence.gps_datetime_utc, CaptureSource.EXIF_GPS),
        )
        for instant, source in derived_from:
            if instant is None or not plausible(_utc(instant)):
                continue
            offset = _derived_offset(exif_local, _utc(instant))
            if offset is not None:
                return _from_instant(_utc(instant), offset, source)
        capture = _from_local(exif_local, _zone_offset_at_local(zone, exif_local), CaptureSource.EXIF_ZONE)
        if plausible(capture.taken_at):
            return capture

    if evidence.video_creation_utc is not None:
        instant = _utc(evidence.video_creation_utc)
        if plausible(instant):
            tag_offset = evidence.video_offset_min
            offset = tag_offset if tag_offset is not None and _offset_ok(tag_offset) else _zone_offset_at(zone, instant)
            return _from_instant(instant, offset, CaptureSource.VIDEO_TAG)

    mediastore = _from_ms(evidence.mediastore_taken_ms)
    if mediastore is not None and plausible(mediastore):
        return _from_instant(mediastore, _zone_offset_at(zone, mediastore), CaptureSource.MEDIASTORE)

    parsed = parse_filename_datetime(evidence.filename)
    if parsed is not None:
        if parsed.is_utc:
            instant = _utc(parsed.value)
            capture = _from_instant(instant, _zone_offset_at(zone, instant), CaptureSource.FILENAME)
        else:
            capture = _from_local(parsed.value, _zone_offset_at_local(zone, parsed.value), CaptureSource.FILENAME)
        if plausible(capture.taken_at):
            return capture

    if evidence.file_mtime is not None:
        mtime = _utc(evidence.file_mtime)
        if mtime < uploaded_at - MTIME_FRESH_COPY_WINDOW and plausible(mtime):
            return _from_instant(mtime, _zone_offset_at(zone, mtime), CaptureSource.FILE_MTIME)

    return _from_instant(uploaded_at, _zone_offset_at(zone, uploaded_at), CaptureSource.UPLOAD)


# --- file names -----------------------------------------------------------------

_NOT_DIGIT = r"(?!\d)"
_FILENAME_PATTERNS: tuple[tuple[re.Pattern[str], bool, bool], ...] = (
    # (pattern with groups Y M D [h m s [ms]], is_utc, date_only)
    (re.compile(r"^PXL_(\d{4})(\d{2})(\d{2})_(\d{2})(\d{2})(\d{2})(\d{3})" + _NOT_DIGIT, re.IGNORECASE), True, False),
    (re.compile(r"^(?:IMG|VID)-(\d{4})(\d{2})(\d{2})-WA\d+", re.IGNORECASE), False, True),
    (
        re.compile(
            r"^(?:IMG|VID|PANO|MVIMG|BURST)_?(\d{4})(\d{2})(\d{2})_(\d{2})(\d{2})(\d{2})" + _NOT_DIGIT, re.IGNORECASE
        ),
        False,
        False,
    ),
    (re.compile(r"_BURST(\d{4})(\d{2})(\d{2})(\d{2})(\d{2})(\d{2})" + _NOT_DIGIT, re.IGNORECASE), False, False),
    (
        re.compile(r"^Screenshot_(\d{4})-(\d{2})-(\d{2})-(\d{2})-(\d{2})-(\d{2})" + _NOT_DIGIT, re.IGNORECASE),
        False,
        False,
    ),
    (
        re.compile(r"^Screenshot_(\d{4})(\d{2})(\d{2})[-_](\d{2})(\d{2})(\d{2})" + _NOT_DIGIT, re.IGNORECASE),
        False,
        False,
    ),
    (
        re.compile(r"^signal-(\d{4})-(\d{2})-(\d{2})-(\d{2})-?(\d{2})-?(\d{2})" + _NOT_DIGIT, re.IGNORECASE),
        False,
        False,
    ),
    (re.compile(r"^(\d{4})(\d{2})(\d{2})_(\d{2})(\d{2})(\d{2})" + _NOT_DIGIT), False, False),
)


def parse_filename_datetime(filename: str) -> FilenameDate | None:
    name = PurePosixPath(filename.replace("\\", "/")).name.strip()
    for pattern, is_utc, date_only in _FILENAME_PATTERNS:
        match = pattern.search(name)
        if match is None:
            continue
        parts = [int(group) for group in match.groups()]
        try:
            if date_only:
                value = datetime(parts[0], parts[1], parts[2], 12, 0, 0)  # noqa: DTZ001 - naive on purpose; tz applied by is_utc
            else:
                micro = parts[6] * 1000 if len(parts) > 6 else 0
                value = datetime(parts[0], parts[1], parts[2], parts[3], parts[4], parts[5], micro)  # noqa: DTZ001 - local wall-clock time on purpose
        except ValueError:
            return None
        if value.year > _MAX_PARSED_YEAR:
            return None
        if is_utc:
            value = value.replace(tzinfo=UTC)
        return FilenameDate(value=value, is_utc=is_utc, date_only=date_only)
    return None


# --- helpers --------------------------------------------------------------------

_EXIF_DATETIME = re.compile(r"^(\d{4})[:\-](\d{2})[:\-](\d{2})[ T](\d{2}):(\d{2}):(\d{2})")
_EXIF_OFFSET = re.compile(r"^([+-])(\d{2}):?(\d{2})$")


def _clean(raw: str | None) -> str:
    return (raw or "").replace("\x00", "").strip()


def _parse_exif_datetime(raw: str | None, subsec: str | None) -> datetime | None:
    match = _EXIF_DATETIME.match(_clean(raw))
    if match is None:
        return None
    try:
        value = datetime(*(int(group) for group in match.groups()))  # noqa: DTZ001 - EXIF local wall-clock time on purpose
    except ValueError:
        return None
    if value.year > _MAX_PARSED_YEAR:
        return None
    digits = _clean(subsec)
    if digits.isdigit():
        value = value.replace(microsecond=int(digits[:6].ljust(6, "0")))
    return value


def _parse_exif_offset(raw: str | None) -> int | None:
    text = _clean(raw)
    if text.upper() == "Z":
        return 0
    match = _EXIF_OFFSET.match(text)
    if match is None:
        return None
    sign, hours, minutes = match.groups()
    if int(minutes) >= 60:
        return None
    offset = (int(hours) * 60 + int(minutes)) * (-1 if sign == "-" else 1)
    return offset if _offset_ok(offset) else None


def _offset_ok(offset_min: int) -> bool:
    return -MAX_OFFSET_MIN <= offset_min <= MAX_OFFSET_MIN


def _derived_offset(local: datetime, instant: datetime) -> int | None:
    wall = instant.replace(tzinfo=None)
    steps = round((local - wall).total_seconds() / _DERIVED_OFFSET_STEP_S)
    offset = steps * _DERIVED_OFFSET_STEP_S // 60
    return offset if _offset_ok(offset) else None


def _zone(name: str | None) -> ZoneInfo | None:
    if not name or not name.strip():
        return None
    try:
        return ZoneInfo(name.strip())
    except (ValueError, OSError, KeyError):
        return None


def _minutes(delta: timedelta | None) -> int | None:
    return None if delta is None else int(delta.total_seconds() // 60)


def _zone_offset_at(zone: ZoneInfo | None, instant: datetime) -> int | None:
    return None if zone is None else _minutes(instant.astimezone(zone).utcoffset())


def _zone_offset_at_local(zone: ZoneInfo | None, local: datetime) -> int | None:
    return None if zone is None else _minutes(local.replace(tzinfo=zone, fold=0).utcoffset())


def _utc(value: datetime) -> datetime:
    return value.replace(tzinfo=UTC) if value.tzinfo is None else value.astimezone(UTC)


def _from_ms(ms: int | None) -> datetime | None:
    if ms is None:
        return None
    try:
        return datetime(1970, 1, 1, tzinfo=UTC) + timedelta(milliseconds=ms)
    except OverflowError:
        return None


def _from_local(local: datetime, offset_min: int | None, source: CaptureSource) -> CaptureTime:
    instant = local.replace(tzinfo=UTC) - timedelta(minutes=offset_min or 0)
    return CaptureTime(taken_at=instant, offset_min=offset_min, taken_local=format_taken_local(local), source=source)


def _from_instant(instant: datetime, offset_min: int | None, source: CaptureSource) -> CaptureTime:
    local = (instant + timedelta(minutes=offset_min or 0)).replace(tzinfo=None)
    return CaptureTime(taken_at=instant, offset_min=offset_min, taken_local=format_taken_local(local), source=source)
