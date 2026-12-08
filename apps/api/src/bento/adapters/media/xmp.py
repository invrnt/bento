"""XMP packet reading and Motion Photo / panorama detection.

Motion Photos keep one file: a still image followed by an MP4. Google writes the layout in XMP
(`GCamera:MotionPhoto` + a `Container:Directory` whose last item carries the video `Item:Length`, or the older
`GCamera:MicroVideo` + `GCamera:MicroVideoOffset`, the video length counted from the end of the file); Samsung
appends a `MotionPhoto_Data` marker right before the MP4. Bento only measures the trailing video
(`motion_video_bytes`); the original stays untouched.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path

from bento.domain.file_io import IO_CHUNK_BYTES

XMP_SCAN_BYTES = 512 * 1024
SAMSUNG_MARKER = b"MotionPhoto_Data"
SAMSUNG_SCAN_MAX_BYTES = 256 * 1024 * 1024

_XMP_START = b"<x:xmpmeta"
_XMP_END = b"</x:xmpmeta>"
_ITEM = re.compile(r"<Container:Item\b([^>]*)>", re.DOTALL)


@dataclass(frozen=True, slots=True)
class XmpFacts:
    motion_photo: bool = False
    motion_video_bytes: int | None = None
    panorama: bool = False


def read_xmp_packet(head: bytes) -> str | None:
    """The first `x:xmpmeta` packet found in `head` (JPEG APP1, HEIF `mime` item, PNG iTXt), as text."""
    start = head.find(_XMP_START)
    if start < 0:
        return None
    end = head.find(_XMP_END, start)
    if end < 0:
        return None
    return head[start : end + len(_XMP_END)].decode("utf-8", errors="replace")


def xmp_value(xmp: str, name: str) -> str | None:
    """`prefix:Name` as an attribute (`Name="v"`) or a simple element (`<Name>v</Name>`)."""
    escaped = re.escape(name)
    attribute = re.search(rf"\b{escaped}\s*=\s*[\"']([^\"']*)[\"']", xmp)
    if attribute:
        return attribute.group(1).strip()
    element = re.search(rf"<{escaped}>([^<]*)</{escaped}>", xmp)
    return element.group(1).strip() if element else None


def parse_xmp_facts(xmp: str | None, *, file_size: int) -> XmpFacts:
    """Motion Photo layout and panorama flag from the XMP text; lengths are checked against `file_size`."""
    if not xmp:
        return XmpFacts()
    panorama = (xmp_value(xmp, "GPano:ProjectionType") or "").lower() == "equirectangular" or (
        (xmp_value(xmp, "GPano:UsePanoramaViewer") or "").lower() == "true"
    )
    motion_flag = _truthy(xmp_value(xmp, "GCamera:MotionPhoto")) or _truthy(xmp_value(xmp, "Camera:MotionPhoto"))
    micro_flag = _truthy(xmp_value(xmp, "GCamera:MicroVideo"))
    length: int | None = None
    if motion_flag:
        length = _directory_video_length(xmp)
    if length is None and micro_flag:
        length = _positive_int(xmp_value(xmp, "GCamera:MicroVideoOffset"))
    if length is not None and not 0 < length < file_size:
        length = None
    return XmpFacts(motion_photo=motion_flag or micro_flag, motion_video_bytes=length, panorama=panorama)


def detect_motion_photo(path: Path, *, file_size: int, xmp: str | None) -> int | None:
    """Length of the trailing MP4 of a Motion Photo, or None when the file is not one."""
    facts = parse_xmp_facts(xmp, file_size=file_size)
    if facts.motion_video_bytes is not None and _starts_mp4(path, file_size - facts.motion_video_bytes):
        return facts.motion_video_bytes
    return samsung_motion_video_bytes(path, file_size=file_size)


def samsung_motion_video_bytes(path: Path, *, file_size: int) -> int | None:
    """Bytes after Samsung's `MotionPhoto_Data` marker when an MP4 follows it."""
    if file_size > SAMSUNG_SCAN_MAX_BYTES:
        return None
    overlap = len(SAMSUNG_MARKER) - 1
    offset = 0
    tail = b""
    candidates: list[int] = []
    try:
        with path.open("rb") as handle:
            while (chunk := handle.read(IO_CHUNK_BYTES)) and len(candidates) < 8:
                window = tail + chunk
                index = window.find(SAMSUNG_MARKER)
                while index >= 0 and len(candidates) < 8:
                    candidates.append(offset - len(tail) + index)
                    index = window.find(SAMSUNG_MARKER, index + 1)
                tail = window[-overlap:]
                offset += len(chunk)
    except OSError:
        return None
    for found in candidates:
        video_start = found + len(SAMSUNG_MARKER)
        if file_size - video_start > 0 and _starts_mp4(path, video_start):
            return file_size - video_start
    return None


def _directory_video_length(xmp: str) -> int | None:
    for match in _ITEM.finditer(xmp):
        attributes = match.group(1)
        semantic = xmp_value(attributes, "Item:Semantic") or ""
        mime = xmp_value(attributes, "Item:Mime") or ""
        if semantic == "MotionPhoto" or mime.startswith("video/"):
            length = _positive_int(xmp_value(attributes, "Item:Length"))
            if length is not None:
                return length
    return None


def _starts_mp4(path: Path, start: int) -> bool:
    if start <= 0:
        return False
    try:
        with path.open("rb") as handle:
            handle.seek(start)
            box = handle.read(8)
    except OSError:
        return False
    return len(box) == 8 and box[4:8] == b"ftyp"


def _truthy(value: str | None) -> bool:
    return value is not None and value.strip().lower() in {"1", "true"}


def _positive_int(value: str | None) -> int | None:
    if value is None:
        return None
    try:
        number = int(value.strip())
    except ValueError:
        return None
    return number if number > 0 else None
