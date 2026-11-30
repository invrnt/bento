"""Video capture time, duration, rotation, and display size.

Desktop/Docker read them with ffprobe (`format.tags`: QuickTime `com.apple.quicktime.creationdate`, an ISO date
with the local offset, then `creation_time`, UTC; stream `duration`, rotation side data or the legacy `rotate`
tag, width/height). ffprobe may be missing: the reader then returns None and capture time falls back to other
evidence. On Android `BridgeMediaMetadataReader` implements the same `VideoTagReaderPort`.
"""

from __future__ import annotations

import asyncio
import json
import re
import subprocess
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any, Protocol

from bento.infrastructure.child_processes import child_environment, resolve_executable

FFPROBE_TIMEOUT_S = 15.0
_OFFSET = re.compile(r"([+-])(\d{2}):?(\d{2})$")


@dataclass(frozen=True, slots=True)
class VideoTags:
    creation_utc: datetime | None = None  # aware UTC
    offset_min: int | None = None  # when the tag carried the local offset
    duration_ms: int | None = None
    width: int | None = None  # display size (rotation applied)
    height: int | None = None
    rotation: int = 0


class VideoTagReaderPort(Protocol):
    async def read_video_tags(self, path: Path) -> VideoTags | None: ...


class FfprobeVideoTagReader:
    def __init__(self, *, timeout_s: float = FFPROBE_TIMEOUT_S) -> None:
        self._timeout_s = timeout_s

    async def read_video_tags(self, path: Path) -> VideoTags | None:
        return await asyncio.to_thread(self._read, path)

    def _read(self, path: Path) -> VideoTags | None:
        ffprobe = resolve_executable("ffprobe")
        if ffprobe is None:
            return None
        command = [ffprobe, "-v", "quiet", "-print_format", "json", "-show_format", "-show_streams", str(path)]
        try:
            completed = subprocess.run(
                command,
                check=False,
                capture_output=True,
                text=True,
                env=child_environment(),
                cwd=path.parent,
                stdin=subprocess.DEVNULL,
                timeout=self._timeout_s,
            )
        except (OSError, subprocess.TimeoutExpired):
            return None
        if completed.returncode != 0:
            return None
        try:
            data = json.loads(completed.stdout)
        except json.JSONDecodeError:
            return None
        return parse_ffprobe(data) if isinstance(data, dict) else None


def parse_ffprobe(data: dict[str, Any]) -> VideoTags:
    """`VideoTags` from `ffprobe -print_format json -show_format -show_streams` output."""
    format_ = data.get("format") if isinstance(data.get("format"), dict) else {}
    streams = [stream for stream in data.get("streams") or () if isinstance(stream, dict)]
    video = next((stream for stream in streams if stream.get("codec_type") == "video"), None)
    format_tags = _tags(format_)
    stream_tags = _tags(video) if video is not None else {}

    creation_utc: datetime | None = None
    offset_min: int | None = None
    apple = format_tags.get("com.apple.quicktime.creationdate")
    if apple:
        creation_utc, offset_min = parse_tag_datetime(apple)
    if creation_utc is None:
        for raw in (format_tags.get("creation_time"), stream_tags.get("creation_time")):
            if raw:
                creation_utc, _ = parse_tag_datetime(raw, assume_utc=True)
                offset_min = None
                if creation_utc is not None:
                    break

    duration_s = _float(video.get("duration")) if video is not None else None
    if duration_s is None:
        duration_s = _float(format_.get("duration"))
    duration_ms = round(duration_s * 1000) if duration_s is not None and duration_s > 0 else None

    rotation = _rotation(video) if video is not None else 0
    width = _positive_int(video.get("width")) if video is not None else None
    height = _positive_int(video.get("height")) if video is not None else None
    if rotation in (90, 270):
        width, height = height, width
    return VideoTags(
        creation_utc=creation_utc,
        offset_min=offset_min,
        duration_ms=duration_ms,
        width=width,
        height=height,
        rotation=rotation,
    )


def parse_tag_datetime(raw: str, *, assume_utc: bool = False) -> tuple[datetime | None, int | None]:
    """ISO date of a video tag -> (aware UTC instant, offset minutes when the text carried one)."""
    text = raw.strip()
    if not text:
        return None, None
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    offset_min: int | None = None
    match = _OFFSET.search(text)
    if match is not None and match.start() > 10 and text[10] in "T ":
        sign, hours, minutes = match.groups()
        offset_min = (int(hours) * 60 + int(minutes)) * (-1 if sign == "-" else 1)
        text = f"{text[: match.start()]}{sign}{hours}:{minutes}"
    try:
        value = datetime.fromisoformat(text)
    except ValueError:
        return None, None
    if value.tzinfo is None:
        if not assume_utc:
            return None, None
        value = value.replace(tzinfo=UTC)
    if raw.strip().endswith("Z") or assume_utc:
        offset_min = None
    return value.astimezone(UTC), offset_min


def _tags(entry: dict[str, Any]) -> dict[str, str]:
    tags = entry.get("tags")
    if not isinstance(tags, dict):
        return {}
    return {str(key).lower(): value for key, value in tags.items() if isinstance(value, str)}


def _rotation(stream: dict[str, Any]) -> int:
    degrees: float | None = None
    for side_data in stream.get("side_data_list") or ():
        if isinstance(side_data, dict) and "rotation" in side_data:
            degrees = _float(side_data.get("rotation"))
            break
    if degrees is None:
        degrees = _float(_tags(stream).get("rotate"))
    if degrees is None:
        return 0
    return round(degrees) % 360 if round(degrees) % 90 == 0 else 0


def _float(value: object) -> float | None:
    if isinstance(value, bool):
        return None
    try:
        return float(value)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        return None


def _positive_int(value: object) -> int | None:
    if isinstance(value, bool) or not isinstance(value, int):
        return None
    return value if value > 0 else None
