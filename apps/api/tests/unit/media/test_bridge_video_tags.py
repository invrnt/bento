from __future__ import annotations

import asyncio
import json
from datetime import UTC, datetime
from pathlib import Path

from bento.adapters.android.media_tools import BridgeMediaMetadataReader


class _Bridge:
    def __init__(self, payload: dict[str, object]) -> None:
        self.payload = payload
        self.calls: list[tuple[str, str]] = []

    def metadata(self, source: str, mime: str) -> str:
        self.calls.append((source, mime))
        return json.dumps(self.payload)


def test_bridge_metadata_reader_is_a_video_tag_reader(tmp_path: Path) -> None:
    bridge = _Bridge(
        {
            "width": 1080,
            "height": 1920,
            "duration_ms": 4200,
            "taken_at": "2024-03-05T15:11:12Z",
            "orientation": None,
            "exif": {},
        }
    )
    tags = asyncio.run(BridgeMediaMetadataReader(bridge).read_video_tags(tmp_path / "v.mp4"))
    assert tags is not None
    assert tags.creation_utc == datetime(2024, 3, 5, 15, 11, 12, tzinfo=UTC) and tags.offset_min is None
    assert (tags.width, tags.height, tags.duration_ms) == (1080, 1920, 4200)
    assert bridge.calls[0][1].startswith("video/")
    empty = asyncio.run(BridgeMediaMetadataReader(_Bridge({"duration_ms": 0})).read_video_tags(tmp_path / "v.mp4"))
    assert empty is not None and empty.creation_utc is None and empty.duration_ms is None
