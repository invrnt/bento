"""`UploadMetadataExtractorPort` on the local file: MIME sniffing, EXIF capture evidence and media facts, XMP
Motion Photo layout, and video tags (`docs/api/photo-backup-contract.md` §3.1).

Capture time is not decided here: the raw evidence goes to `resolve_capture_time` in the ingestion service.
"""

from __future__ import annotations

import asyncio
import hashlib
import math
import mimetypes
import numbers
import re
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from bento.adapters.media.image_formats import open_formats
from bento.adapters.media.video_tags import FfprobeVideoTagReader, VideoTagReaderPort, VideoTags
from bento.adapters.media.xmp import XMP_SCAN_BYTES, detect_motion_photo, parse_xmp_facts, read_xmp_packet
from bento.domain.assets import MediaSubtype
from bento.domain.exif import summarize_exif
from bento.domain.file_io import IO_CHUNK_BYTES
from bento.domain.filenames import sanitize_filename
from bento.domain.photo_time import CaptureEvidence
from bento.ports.ingestion import UNSET_UPLOADED_AT, ExtractedUploadMetadata

HEADER_BYTES = 512
_HEIC_BRANDS = frozenset({b"heic", b"heix", b"hevc", b"heim", b"heis", b"hevx"})
_HEIF_BRANDS = frozenset({b"mif1", b"msf1"})
_AVIF_BRANDS = frozenset({b"avif", b"avis"})
_MOTION_PHOTO_MIME_TYPES = frozenset({"image/jpeg", "image/heic", "image/heif"})
# Long/short side ratios of phone, tablet and desktop screens (PNG screenshots carry no camera EXIF).
_SCREEN_RATIOS = (16 / 9, 18 / 9, 18.5 / 9, 19 / 9, 19.5 / 9, 20 / 9, 21 / 9, 16 / 10, 4 / 3, 3 / 2)
_SCREENSHOT_NAME = re.compile(r"screenshot|captura", re.IGNORECASE)
_SCREEN_RECORDING_NAME = re.compile(r"screen[ _-]?record|grabaci[oó]n de pantalla", re.IGNORECASE)
_PANORAMA_NAME = re.compile(r"^PANO_", re.IGNORECASE)
_BURST_NAME = re.compile(r"BURST", re.IGNORECASE)


class LocalUploadMetadataExtractor:
    def __init__(self, *, video_tags: VideoTagReaderPort | None = None) -> None:
        self._video_tags: VideoTagReaderPort = video_tags or FfprobeVideoTagReader()

    async def extract(
        self,
        source_path: Path,
        *,
        original_filename: str,
        declared_mime_type: str | None,
    ) -> ExtractedUploadMetadata:
        filename = sanitize_filename(original_filename)
        size_bytes, sha256, head = await asyncio.to_thread(_file_size_sha256_head, source_path)
        mime_type = detect_mime_type(filename, declared_mime_type, head[:HEADER_BYTES])
        image = ImageFacts()
        video: VideoTags | None = None
        motion_video_bytes: int | None = None
        panorama = False
        if mime_type.startswith("image/"):
            image = await asyncio.to_thread(read_image_facts, source_path)
            xmp = read_xmp_packet(head)
            panorama = parse_xmp_facts(xmp, file_size=size_bytes).panorama
            if mime_type in _MOTION_PHOTO_MIME_TYPES:
                motion_video_bytes = await asyncio.to_thread(
                    detect_motion_photo, source_path, file_size=size_bytes, xmp=xmp
                )
        elif mime_type.startswith("video/"):
            video = await self._video_tags.read_video_tags(source_path)

        summary = summarize_exif(image.exif)
        evidence = CaptureEvidence(
            filename=filename,
            uploaded_at=UNSET_UPLOADED_AT,
            exif_datetime_original=image.datetime_original,
            exif_offset=image.offset,
            exif_subsec=image.subsec,
            gps_datetime_utc=image.gps_datetime_utc,
            video_creation_utc=video.creation_utc if video is not None else None,
            video_offset_min=video.offset_min if video is not None else None,
        )
        return ExtractedUploadMetadata(
            filename=filename,
            mime_type=mime_type,
            size_bytes=size_bytes,
            sha256=sha256,
            exif=image.exif,
            evidence=evidence,
            width=video.width if video is not None else image.width,
            height=video.height if video is not None else image.height,
            duration_ms=video.duration_ms if video is not None else None,
            orientation=image.orientation,
            gps_lat=summary.latitude if summary is not None else None,
            gps_lon=summary.longitude if summary is not None else None,
            camera_make=_cap(summary.camera_make) if summary is not None else None,
            camera_model=_cap(summary.camera_model) if summary is not None else None,
            media_subtype=media_subtype(
                filename=filename,
                mime_type=mime_type,
                motion=motion_video_bytes is not None,
                panorama=panorama,
                has_camera_exif=summary is not None and (summary.camera_make or summary.camera_model) is not None,
                width=image.width,
                height=image.height,
            ),
            motion_video_bytes=motion_video_bytes,
        )


@dataclass(frozen=True, slots=True)
class ImageFacts:
    exif: dict[str, Any] | None = None
    width: int | None = None
    height: int | None = None
    orientation: int | None = None
    datetime_original: str | None = None
    offset: str | None = None
    subsec: str | None = None
    gps_datetime_utc: datetime | None = None


def detect_mime_type(filename: str, declared_mime_type: str | None, header: bytes) -> str:
    sniffed = sniff_mime_type(header)
    if sniffed is not None:
        return sniffed
    guessed, _ = mimetypes.guess_type(filename)
    if guessed:
        return guessed
    if declared_mime_type and declared_mime_type.strip() and declared_mime_type != "application/octet-stream":
        return declared_mime_type
    return "application/octet-stream"


def sniff_mime_type(header: bytes) -> str | None:
    if header.startswith(b"%PDF-"):
        return "application/pdf"
    if header.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if header.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if header.startswith((b"GIF87a", b"GIF89a")):
        return "image/gif"
    if len(header) >= 12 and header[4:8] == b"ftyp":
        return _ftyp_mime_type(header)
    return None


def _ftyp_mime_type(header: bytes) -> str:
    major = header[8:12]
    box_size = int.from_bytes(header[0:4], "big")
    end = min(len(header), box_size) if box_size >= 16 else 16
    compatible = {header[index : index + 4] for index in range(16, end - 3, 4)}
    if major in _HEIC_BRANDS:
        return "image/heic"
    if major in _AVIF_BRANDS:
        return "image/avif"
    if major in _HEIF_BRANDS:
        if compatible & _HEIC_BRANDS:
            return "image/heic"
        if compatible & _AVIF_BRANDS:
            return "image/avif"
        return "image/heif"
    if major == b"qt  ":
        return "video/quicktime"
    if major.startswith((b"3gp", b"3g2")):
        return "video/3gpp"
    if major == b"M4A ":
        return "audio/mp4"
    return "video/mp4"  # mp41/mp42/isom/iso*/M4V/dash/...


def media_subtype(
    *,
    filename: str,
    mime_type: str,
    motion: bool,
    panorama: bool,
    has_camera_exif: bool,
    width: int | None,
    height: int | None,
) -> MediaSubtype | None:
    if mime_type.startswith("video/"):
        return MediaSubtype.SCREEN_RECORDING if _SCREEN_RECORDING_NAME.search(filename) else MediaSubtype.VIDEO
    if not mime_type.startswith("image/"):
        return None
    if motion:
        return MediaSubtype.MOTION_PHOTO
    if _SCREENSHOT_NAME.search(filename):
        return MediaSubtype.SCREENSHOT
    if mime_type == "image/png" and not has_camera_exif and _screen_sized(width, height):
        return MediaSubtype.SCREENSHOT
    if panorama or _PANORAMA_NAME.search(filename):
        return MediaSubtype.PANORAMA
    if _BURST_NAME.search(filename):
        return MediaSubtype.BURST
    return MediaSubtype.PHOTO


def _screen_sized(width: int | None, height: int | None) -> bool:
    if not width or not height or min(width, height) < 320:
        return False
    ratio = max(width, height) / min(width, height)
    return any(abs(ratio - screen) / screen <= 0.01 for screen in _SCREEN_RATIOS)


def _file_size_sha256_head(path: Path) -> tuple[int, str, bytes]:
    digest = hashlib.sha256()
    size = 0
    head = bytearray()
    with path.open("rb") as handle:
        while chunk := handle.read(IO_CHUNK_BYTES):
            if len(head) < XMP_SCAN_BYTES:
                head.extend(chunk[: XMP_SCAN_BYTES - len(head)])
            size += len(chunk)
            digest.update(chunk)
    return size, digest.hexdigest(), bytes(head)


def read_image_facts(source_path: Path) -> ImageFacts:
    try:
        from PIL import ExifTags, Image
    except ImportError:
        return ImageFacts()

    try:
        with Image.open(source_path, formats=open_formats()) as image:
            width, height = image.size
            raw_exif = image.getexif()
            mapped: dict[str, Any] = {}
            if raw_exif:
                # Camera fields (DateTimeOriginal, exposure, lens) live in the Exif sub-IFD, not in IFD0.
                entries = [
                    (ExifTags.TAGS.get(key, str(key)), value)
                    for key, value in (*raw_exif.items(), *raw_exif.get_ifd(ExifTags.IFD.Exif).items())
                    if key not in (ExifTags.Base.ExifOffset, ExifTags.Base.GPSInfo)
                ]
                entries.extend(
                    (ExifTags.GPSTAGS.get(key, f"GPS{key}"), value)
                    for key, value in raw_exif.get_ifd(ExifTags.IFD.GPSInfo).items()
                )
                for tag_name, value in entries:
                    serializable = _json_safe_exif_value(value)
                    if serializable is not None:
                        mapped[tag_name] = serializable
    except Exception:  # noqa: BLE001 - best-effort EXIF read: any decoder failure yields empty facts
        return ImageFacts()

    orientation = _orientation(mapped.get("Orientation"))
    if orientation is not None and orientation >= 5:
        width, height = height, width
    original, offset, subsec = _capture_fields(mapped)
    return ImageFacts(
        exif=mapped or None,
        width=width if width > 0 else None,
        height=height if height > 0 else None,
        orientation=orientation,
        datetime_original=original,
        offset=offset,
        subsec=subsec,
        gps_datetime_utc=gps_datetime_utc(mapped.get("GPSDateStamp"), mapped.get("GPSTimeStamp")),
    )


def _capture_fields(exif: dict[str, Any]) -> tuple[str | None, str | None, str | None]:
    for suffix in ("Original", "Digitized"):
        value = _text(exif.get(f"DateTime{suffix}"))
        if value:
            return value, _text(exif.get(f"OffsetTime{suffix}")), _text(exif.get(f"SubsecTime{suffix}"))
    return None, None, None


def gps_datetime_utc(date_stamp: object, time_stamp: object) -> datetime | None:
    """GPSDateStamp ("YYYY:MM:DD") + GPSTimeStamp ([h, m, s] UTC) -> aware UTC datetime."""
    date_text = _text(date_stamp)
    if not date_text or not isinstance(time_stamp, list) or len(time_stamp) != 3:
        return None
    try:
        day = datetime.strptime(date_text.replace("-", ":"), "%Y:%m:%d")  # noqa: DTZ007 - only y/m/d are read; UTC is applied below
        hours, minutes, seconds = (float(part) for part in time_stamp)
    except (TypeError, ValueError):
        return None
    if not (0 <= hours < 24 and 0 <= minutes < 60 and 0 <= seconds < 61):
        return None
    whole = int(seconds)
    try:
        return datetime(
            day.year,
            day.month,
            day.day,
            int(hours),
            int(minutes),
            min(whole, 59),
            min(999_999, round((seconds - whole) * 1_000_000)) if whole < 60 else 0,
            tzinfo=UTC,
        )
    except ValueError:
        return None


def _orientation(value: object) -> int | None:
    if isinstance(value, bool) or not isinstance(value, int):
        return None
    return value if 1 <= value <= 8 else None


def _text(value: object) -> str | None:
    if not isinstance(value, str):
        return None
    cleaned = value.strip().strip("\x00").strip()
    return cleaned or None


def _cap(value: str | None) -> str | None:
    return value[:128] if value else None


def _json_safe_exif_value(value: object) -> Any | None:
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, (str, int, float, bool)) or value is None:
        return value
    if isinstance(value, numbers.Rational):  # Pillow's IFDRational (exposure, f-number, GPS degrees)
        if not value.denominator:
            return None
        return float(value)
    if isinstance(value, bytes):
        return value[:64].hex()
    if isinstance(value, tuple):
        items = [_json_safe_exif_value(item) for item in value[:32]]
        return [item for item in items if item is not None]
    return str(value)
