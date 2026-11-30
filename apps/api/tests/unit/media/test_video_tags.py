from __future__ import annotations

import asyncio
from datetime import UTC, datetime
from pathlib import Path

import pytest

from bento.adapters.media import video_tags
from bento.adapters.media.video_tags import FfprobeVideoTagReader, parse_ffprobe, parse_tag_datetime


def test_quicktime_creationdate_keeps_the_local_offset() -> None:
    tags = parse_ffprobe(
        {
            "format": {
                "duration": "12.480000",
                "tags": {
                    "com.apple.quicktime.creationdate": "2024-03-05T10:11:12-0500",
                    "creation_time": "2024-03-05T15:11:13.000000Z",
                },
            },
            "streams": [
                {"codec_type": "audio", "duration": "99"},
                {
                    "codec_type": "video",
                    "width": 1920,
                    "height": 1080,
                    "duration": "12.400000",
                    "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}],
                },
            ],
        }
    )
    assert tags.creation_utc == datetime(2024, 3, 5, 15, 11, 12, tzinfo=UTC)
    assert tags.offset_min == -300
    assert (tags.width, tags.height, tags.rotation, tags.duration_ms) == (1080, 1920, 270, 12400)


def test_creation_time_is_utc_without_offset_and_legacy_rotate_tag() -> None:
    tags = parse_ffprobe(
        {
            "format": {"duration": "3.5", "tags": {"creation_time": "2023-07-01T08:00:00.000000Z"}},
            "streams": [{"codec_type": "video", "width": 640, "height": 480, "tags": {"rotate": "180"}}],
        }
    )
    assert tags.creation_utc == datetime(2023, 7, 1, 8, tzinfo=UTC) and tags.offset_min is None
    assert (tags.width, tags.height, tags.rotation, tags.duration_ms) == (640, 480, 180, 3500)


def test_missing_or_garbage_tags() -> None:
    tags = parse_ffprobe({"format": {"tags": {"creation_time": "nonsense"}}, "streams": []})
    assert tags.creation_utc is None and tags.duration_ms is None and tags.width is None
    assert parse_tag_datetime("2024-03-05T10:11:12") == (None, None)
    assert parse_tag_datetime("2024-03-05 10:11:12+05:30") == (datetime(2024, 3, 5, 4, 41, 12, tzinfo=UTC), 330)


def test_absent_ffprobe_reads_nothing(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(video_tags, "resolve_executable", lambda name: None)
    path = tmp_path / "v.mp4"
    path.write_bytes(b"\x00")
    assert asyncio.run(FfprobeVideoTagReader().read_video_tags(path)) is None
