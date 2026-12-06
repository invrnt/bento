from __future__ import annotations

from datetime import UTC, date, datetime

import pytest

from bento.domain.assets import Asset, AssetKind, AssetMetadata, AssetMode, MediaSubtype, ProcessingState
from bento.domain.backup import BackupPolicy, BackupSource, BackupSuggestion, BackupSuggestionKind, MediaBucket
from bento.domain.errors import ValidationFailedError
from bento.domain.photo_layout import Placement
from bento.domain.photo_time import CaptureSource, CaptureTime
from bento.domain.photos import TimelineFilter, TimelineFilterSpec

NOW = datetime(2026, 11, 29, 12, 0, tzinfo=UTC)
LATER = datetime(2026, 11, 29, 13, 0, tzinfo=UTC)
CAPTURE = CaptureTime(
    taken_at=datetime(2026, 11, 29, 2, 30, tzinfo=UTC),
    offset_min=-300,
    taken_local="2026-11-28T21:30:00.000000",
    source=CaptureSource.EXIF_OFFSET,
)


def _asset(**changes: object) -> Asset:
    values: dict[str, object] = {
        "id": "asset_1",
        "kind": AssetKind.IMAGE,
        "mode": AssetMode.PHOTOS,
        "folder_id": None,
        "filename": "IMG_1.jpg",
        "metadata": AssetMetadata(
            original_filename="IMG_1.jpg", mime_type="image/jpeg", size_bytes=10, sha256="a" * 64
        ),
        "processing_state": ProcessingState.INDEXED,
        "favorite": False,
        "created_at": NOW,
        "updated_at": NOW,
    }
    values.update(changes)
    return Asset(**values)  # type: ignore[arg-type]


def test_new_fields_default_to_unknown_and_auto_placement() -> None:
    asset = _asset()
    assert asset.placement is Placement.AUTO
    assert asset.rotation == 0
    assert asset.replaced_by is None
    metadata = asset.metadata
    assert (metadata.taken_local, metadata.taken_offset_min, metadata.taken_source, metadata.media_subtype) == (
        None,
        None,
        None,
        None,
    )


def test_with_capture_sets_every_capture_field_and_keeps_the_rest() -> None:
    metadata = AssetMetadata(
        original_filename="x.jpg", mime_type="image/jpeg", size_bytes=1, sha256="b" * 64, width=4000, height=3000
    )
    updated = metadata.with_capture(CAPTURE)
    assert updated.taken_at == CAPTURE.taken_at
    assert updated.taken_offset_min == -300
    assert updated.taken_local == "2026-11-28T21:30:00.000000"
    assert updated.taken_source is CaptureSource.EXIF_OFFSET
    assert (updated.width, updated.height) == (4000, 3000)


def test_edit_capture_updates_metadata_and_timestamp() -> None:
    edited = _asset().edit_capture(CAPTURE, LATER)
    assert edited.metadata.taken_local == CAPTURE.taken_local
    assert edited.updated_at == LATER


def test_rotate_accumulates_modulo_360() -> None:
    asset = _asset()
    assert asset.rotate(90, LATER).rotation == 90
    assert asset.rotate(-90, LATER).rotation == 270
    assert asset.rotate(180, LATER).rotate(180, LATER).rotation == 0
    assert asset.rotate(90, LATER).updated_at == LATER


@pytest.mark.parametrize("degrees", [0, 45, 270, 360, -180])
def test_rotate_rejects_other_steps(degrees: int) -> None:
    with pytest.raises(ValidationFailedError):
        _asset().rotate(degrees, LATER)


def test_rotation_must_be_a_right_angle() -> None:
    with pytest.raises(ValidationFailedError):
        _asset(rotation=45)


def test_move_to_is_manual_by_default_and_auto_on_request() -> None:
    moved = _asset().move_to("folder_x", LATER)
    assert (moved.folder_id, moved.placement, moved.updated_at) == ("folder_x", Placement.MANUAL, LATER)
    placed = _asset(placement=Placement.MANUAL).move_to("folder_y", LATER, placement=Placement.AUTO)
    assert placed.placement is Placement.AUTO


def test_negative_media_sizes_are_rejected() -> None:
    with pytest.raises(ValidationFailedError):
        AssetMetadata(original_filename="x", mime_type="video/mp4", size_bytes=1, sha256="c" * 64, duration_ms=-1)


def test_media_subtype_values() -> None:
    assert MediaSubtype("motion_photo") is MediaSubtype.MOTION_PHOTO
    assert {member.value for member in MediaSubtype} == {
        "photo",
        "video",
        "motion_photo",
        "screenshot",
        "screen_recording",
        "panorama",
        "burst",
    }


def test_backup_domain_defaults() -> None:
    source = BackupSource(id="s", path="/p", label="P", enabled=True, created_at=NOW, updated_at=NOW)
    assert (source.since_ms, source.bucket_kind, source.one_shot) == (None, None, False)
    suggestion = BackupSuggestion(path="/p", label="P", kind=BackupSuggestionKind.PICTURES)
    assert (suggestion.recommended, suggestion.is_new, suggestion.size_bytes, suggestion.bucket_kind) == (
        False,
        False,
        None,
        None,
    )
    assert not hasattr(suggestion, "suggested")
    assert MediaBucket(bucket_id="b", name="Camera", relative_path="DCIM/Camera/", count=1).size_bytes == 0
    policy = BackupPolicy()
    assert policy.camera_auto and policy.include_videos


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        (None, TimelineFilterSpec()),
        ("", TimelineFilterSpec()),
        ("all", TimelineFilterSpec(TimelineFilter.ALL)),
        ("favorites", TimelineFilterSpec(TimelineFilter.FAVORITES)),
        ("motion", TimelineFilterSpec(TimelineFilter.MOTION)),
        ("album:album_1", TimelineFilterSpec(TimelineFilter.ALBUM, "album_1")),
        ("device:dev:1", TimelineFilterSpec(TimelineFilter.DEVICE, "dev:1")),
    ],
)
def test_timeline_filter_parse(raw: str | None, expected: TimelineFilterSpec) -> None:
    parsed = TimelineFilterSpec.parse(raw)
    assert parsed == expected
    assert TimelineFilterSpec.parse(parsed.wire) == parsed


@pytest.mark.parametrize("raw", ["nope", "album", "album:", "favorites:x", "device"])
def test_timeline_filter_parse_rejects_invalid(raw: str) -> None:
    with pytest.raises(ValidationFailedError):
        TimelineFilterSpec.parse(raw)


def test_capture_local_date_matches_taken_local() -> None:
    assert CAPTURE.local_date == date(2026, 11, 28)
