"""Photo gallery HTTP contract (`api/photo-backup-contract.md` §3.4): local-time timeline with filters, month index,
selections and bulk actions, date edit, rotation, memories, detail sources and the Motion Photo video."""

from __future__ import annotations

import asyncio
import hashlib
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
from fastapi.testclient import TestClient
from sqlalchemy import update
from tests.api.assets.test_assets_api import _migrated_data_dir

from bento.adapters.repositories import SQLiteAssetRepository
from bento.domain.assets import Asset, AssetKind, AssetMetadata, AssetMode, MediaSubtype, ProcessingState
from bento.domain.photo_layout import photo_folder_ids
from bento.domain.photo_time import CaptureSource
from bento.infrastructure.db.engine import create_session_factory, session_scope, sqlite_url
from bento.infrastructure.db.models import AlbumAssetModel, AlbumModel, AssetModel, AssetSourceModel, DeviceModel
from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app

NOW = datetime(2026, 11, 29, 12, 0, tzinfo=UTC)


def _asset(
    asset_id: str,
    taken_local: str,
    *,
    offset_min: int = -300,
    kind: AssetKind = AssetKind.IMAGE,
    subtype: MediaSubtype | None = MediaSubtype.PHOTO,
    favorite: bool = False,
    source: CaptureSource = CaptureSource.EXIF_OFFSET,
    motion_bytes: int | None = None,
) -> Asset:
    local = datetime.fromisoformat(taken_local)
    return Asset(
        id=asset_id,
        kind=kind,
        mode=AssetMode.PHOTOS,
        folder_id=None,
        filename=f"{asset_id}.jpg",
        metadata=AssetMetadata(
            original_filename=f"{asset_id}.jpg",
            mime_type="video/mp4" if kind == AssetKind.VIDEO else "image/jpeg",
            size_bytes=100,
            sha256=hashlib.sha256(asset_id.encode()).hexdigest(),
            taken_at=(local - timedelta(minutes=offset_min)).replace(tzinfo=UTC),
            taken_offset_min=offset_min,
            taken_local=local.strftime("%Y-%m-%dT%H:%M:%S.%f"),
            taken_source=source,
            width=4000,
            height=3000,
            media_subtype=subtype,
            motion_video_bytes=motion_bytes,
        ),
        processing_state=ProcessingState.INDEXED,
        favorite=favorite,
        created_at=NOW,
        updated_at=NOW,
    )


@pytest.fixture
def gallery(tmp_path: Path) -> tuple[TestClient, object]:
    data_dir = _migrated_data_dir(tmp_path)
    factory = create_session_factory(sqlite_url(data_dir / "db" / "bento.sqlite3"))
    assets = [
        # 23:30 in Bogotá is already the next day in UTC: grouped by the local day.
        _asset("asset_a", "2026-03-10T23:30:00", favorite=True),
        _asset("asset_b", "2026-03-10T08:00:00", kind=AssetKind.VIDEO, subtype=MediaSubtype.VIDEO),
        _asset("asset_c", "2026-03-02T09:00:00", subtype=MediaSubtype.SCREENSHOT, source=CaptureSource.FILENAME),
        _asset("asset_d", "2026-02-14T19:00:00", subtype=MediaSubtype.MOTION_PHOTO, motion_bytes=10),
        _asset("asset_e", "2025-12-31T23:59:59", favorite=True),
    ]

    async def seed() -> None:
        repository = SQLiteAssetRepository(factory)
        for asset in assets:
            await repository.add(asset)

    asyncio.run(seed())
    with session_scope(factory) as session:
        session.add(AlbumModel(id="album_1", title="Viaje", created_at=NOW, updated_at=NOW))
        session.add(DeviceModel(id="dev_pixel", name="Pixel de Ana", platform="android", public_key="k", added_at=NOW))
        session.flush()
        session.add_all(
            [AlbumAssetModel(album_id="album_1", asset_id=i, created_at=NOW) for i in ("asset_b", "asset_e")]
        )
        session.add(
            AssetSourceModel(
                asset_id="asset_c", device_id="dev_pixel", kind="phone_folder", label="Cámara", added_at=NOW
            )
        )
    client = TestClient(create_app(Settings(data_dir=str(data_dir), storage_backend="local")))
    return client, factory


def _ids(page: dict) -> list[str]:  # type: ignore[type-arg]
    return [asset["id"] for group in page["groups"] for asset in group["assets"]]


def test_timeline_orders_by_local_time_groups_by_local_day_and_pages_by_keyset(gallery) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    body = client.get("/api/photos/timeline").json()
    assert _ids(body) == ["asset_a", "asset_b", "asset_c", "asset_d", "asset_e"]
    assert [group["date"] for group in body["groups"]] == ["2026-03-10", "2026-03-02", "2026-02-14", "2025-12-31"]
    first = body["groups"][0]["assets"][0]
    assert first["taken_local"] == "2026-03-10T23:30:00.000000" and first["taken_offset_min"] == -300
    assert first["width"] == 4000 and first["height"] == 3000 and first["placement"] == "auto"
    assert body["groups"][1]["assets"][0]["date_estimated"] is True

    seen: list[str] = []
    cursor = None
    while True:
        params = {"limit": 2} | ({"cursor": cursor} if cursor else {})
        page = client.get("/api/photos/timeline", params=params).json()
        seen += _ids(page)
        cursor = page["next_cursor"]
        if cursor is None:
            break
    assert seen == _ids(body)

    legacy = client.get("/api/photos/timeline", params={"cursor": "2"})
    assert legacy.status_code == 400 and legacy.json()["error"]["code"] == "validation_failed"


@pytest.mark.parametrize(
    ("filter_", "expected"),
    [
        ("all", ["asset_a", "asset_b", "asset_c", "asset_d", "asset_e"]),
        ("favorites", ["asset_a", "asset_e"]),
        ("videos", ["asset_b"]),
        ("screenshots", ["asset_c"]),
        ("motion", ["asset_d"]),
        ("album:album_1", ["asset_b", "asset_e"]),
        ("device:dev_pixel", ["asset_c"]),
    ],
)
def test_timeline_filters_share_the_cursor_and_the_index(gallery, filter_: str, expected: list[str]) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    assert _ids(client.get("/api/photos/timeline", params={"filter": filter_}).json()) == expected
    months = client.get("/api/photos/timeline/index", params={"filter": filter_}).json()["months"]
    assert sum(month["count"] for month in months) == len(expected)


def test_invalid_filters_are_rejected(gallery) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    for value in ("bogus", "album", "favorites:x", "album:"):
        assert client.get("/api/photos/timeline", params={"filter": value}).status_code == 400
    assert client.get("/api/photos/timeline/index", params={"filter": "nope"}).status_code == 400


def test_month_index_uses_local_months_and_cursors_jump_to_the_month(gallery) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    months = client.get("/api/photos/timeline/index").json()["months"]
    assert [(month["month"], month["count"]) for month in months] == [("2026-03", 3), ("2026-02", 1), ("2025-12", 1)]
    february = client.get("/api/photos/timeline", params={"cursor": months[1]["first_cursor"]}).json()
    assert _ids(february) == ["asset_d", "asset_e"]


def test_selection_by_prefix_bounds_and_bulk_actions(gallery) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    march = client.post("/api/photos/selection", json={"from_local": "2026-03", "to_local": "2026-02"}).json()
    assert march["count"] == 3
    day = client.post("/api/photos/selection", json={"from_local": "2026-03-10", "to_local": "2026-03-09"}).json()
    assert day["count"] == 2
    everything = client.post("/api/photos/selection", json={"filter": "favorites"}).json()
    assert everything["count"] == 2
    explicit = client.post("/api/photos/selection", json={"asset_ids": ["asset_c"]}).json()
    assert explicit["count"] == 1
    assert client.post("/api/photos/selection", json={"from_local": "marzo"}).status_code == 400

    favorited = client.post("/api/photos/bulk", json={"selection_id": march["selection_id"], "action": "favorite"})
    assert favorited.status_code == 200 and favorited.json() == {"count": 3}
    assert _ids(client.get("/api/photos/timeline", params={"filter": "favorites"}).json()) == [
        "asset_a",
        "asset_b",
        "asset_c",
        "asset_e",
    ]
    album = client.post(
        "/api/photos/bulk",
        json={"asset_ids": ["asset_a", "asset_missing"], "action": "add_to_album", "album_id": "album_1"},
    )
    assert album.json() == {"count": 1}
    assert "asset_a" in client.get("/api/photos/albums/album_1").json()["asset_ids"]

    trashed = client.post("/api/photos/bulk", json={"selection_id": explicit["selection_id"], "action": "trash"})
    assert trashed.json() == {"count": 1}
    assert "asset_c" not in _ids(client.get("/api/photos/timeline").json())

    missing = client.post("/api/photos/bulk", json={"selection_id": "sel_gone", "action": "favorite"})
    assert missing.status_code == 404 and missing.json()["error"]["code"] == "selection_not_found"
    assert client.post("/api/photos/bulk", json={"asset_ids": ["asset_a"], "action": "explode"}).status_code == 422


def test_bulk_date_shift_and_set_move_auto_photos_to_their_month(gallery) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    shifted = client.post(
        "/api/photos/bulk", json={"asset_ids": ["asset_a"], "action": "shift_date", "delta_minutes": 60}
    )
    assert shifted.json() == {"count": 1}
    moved = client.get("/api/assets/asset_a").json()
    assert moved["taken_local"] == "2026-03-11T00:30:00.000000" and moved["taken_source"] == "user"
    assert moved["folder_id"] == photo_folder_ids(datetime(2026, 3, 11).date())[2]

    set_ = client.post(
        "/api/photos/bulk",
        json={
            "asset_ids": ["asset_b", "asset_e"],
            "action": "set_date",
            "taken_local": "2020-01-05T10:00:00",
            "offset_min": 60,
        },
    )
    assert set_.json() == {"count": 2}
    assert _ids(client.get("/api/photos/timeline").json())[-2:] == ["asset_e", "asset_b"]
    assert client.post("/api/photos/bulk", json={"asset_ids": ["asset_a"], "action": "shift_date"}).status_code == 400


def test_edit_date_and_rotate(gallery) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    edited = client.patch("/api/photos/asset_c/date", json={"taken_local": "2024-07-01T18:45:00", "offset_min": -300})
    assert edited.status_code == 200
    body = edited.json()
    assert body["taken_local"] == "2024-07-01T18:45:00.000000" and body["taken_offset_min"] == -300
    assert body["taken_source"] == "user" and body["date_estimated"] is False
    assert body["taken_at"].startswith("2024-07-01T23:45:00")
    assert (
        client.patch("/api/photos/asset_c/date", json={"taken_local": "2024-07-01T18:45:00+02:00"}).status_code == 400
    )
    assert (
        client.patch("/api/photos/asset_missing/date", json={"taken_local": "2024-07-01T18:45:00"}).status_code == 404
    )

    assert client.post("/api/photos/asset_a/rotate", json={"degrees": 90}).json()["rotation"] == 90
    assert client.post("/api/photos/asset_a/rotate", json={"degrees": 180}).json()["rotation"] == 270
    assert client.post("/api/photos/asset_a/rotate", json={"degrees": -90}).json()["rotation"] == 180
    assert client.post("/api/photos/asset_a/rotate", json={"degrees": 45}).status_code == 422


def test_memories_are_past_years_same_local_day_at_least_three_items(tmp_path: Path) -> None:
    data_dir = _migrated_data_dir(tmp_path)
    factory = create_session_factory(sqlite_url(data_dir / "db" / "bento.sqlite3"))
    seeds = [
        *(_asset(f"asset_2023_{n}", f"2023-11-29T1{n}:00:00") for n in range(3)),
        *(_asset(f"asset_2022_{n}", f"2022-11-29T1{n}:00:00") for n in range(2)),
        *(_asset(f"asset_2020_{n}", f"2020-11-29T0{n}:00:00") for n in range(4)),
        *(_asset(f"asset_2026_{n}", f"2026-11-29T0{n}:00:00") for n in range(3)),
        *(_asset(f"asset_2010_{n}", f"2010-11-29T0{n}:00:00") for n in range(3)),  # older than 10 years
        *(_asset(f"asset_near_{n}", f"2023-11-28T0{n}:00:00") for n in range(3)),
    ]

    async def seed() -> None:
        repository = SQLiteAssetRepository(factory)
        for asset in seeds:
            await repository.add(asset)

    asyncio.run(seed())
    client = TestClient(create_app(Settings(data_dir=str(data_dir), storage_backend="local")))
    items = client.get("/api/photos/memories", params={"today": "2026-11-29"}).json()["items"]
    assert [(item["years_ago"], item["day"], item["count"]) for item in items] == [
        (3, "2023-11-29", 3),
        (6, "2020-11-29", 4),
    ]
    assert items[0]["cover_asset_id"] == "asset_2023_2"
    page = client.get("/api/photos/timeline", params={"cursor": items[0]["cursor"], "limit": 1}).json()
    assert _ids(page) == ["asset_2023_2"]
    assert client.get("/api/photos/memories").status_code == 422


def test_photo_detail_lists_sources_and_the_previous_version(gallery) -> None:  # type: ignore[no-untyped-def]
    client, factory = gallery
    with session_scope(factory) as session:
        session.execute(
            update(AssetModel).where(AssetModel.id == "asset_e").values(replaced_by="asset_c", deleted_at=NOW)
        )
    body = client.get("/api/photos/asset_c").json()
    assert body["sources"] == [
        {
            "device_id": "dev_pixel",
            "device_name": "Pixel de Ana",
            "kind": "phone_folder",
            "label": "Cámara",
            "added_at": NOW.isoformat(),
        }
    ]
    assert body["previous_version_id"] == "asset_e"
    assert client.get("/api/assets/asset_c").json()["sources"] == []


def test_motion_video_streams_the_trailing_bytes_with_ranges(tmp_path: Path) -> None:
    data_dir = _migrated_data_dir(tmp_path)
    client = TestClient(create_app(Settings(data_dir=str(data_dir), storage_backend="local")))
    payload = b"JPEGDATA" + b"\x00\x00\x00\x18ftypmp42" + b"VIDEO-BYTES"
    uploaded = client.post(
        "/api/assets/upload", files={"file": ("motion.txt", payload, "text/plain")}, data={"mode": "photos"}
    ).json()
    assert client.get(f"/api/assets/{uploaded['id']}/motion").status_code == 404

    factory = create_session_factory(sqlite_url(data_dir / "db" / "bento.sqlite3"))
    video = payload[8:]
    with session_scope(factory) as session:
        session.execute(
            update(AssetModel)
            .where(AssetModel.id == uploaded["id"])
            .values(media_subtype=MediaSubtype.MOTION_PHOTO.value, motion_video_bytes=len(video))
        )
    whole = client.get(f"/api/assets/{uploaded['id']}/motion")
    assert whole.status_code == 200 and whole.content == video
    assert whole.headers["content-type"] == "video/mp4" and whole.headers["accept-ranges"] == "bytes"
    part = client.get(f"/api/assets/{uploaded['id']}/motion", headers={"Range": "bytes=4-7"})
    assert part.status_code == 206 and part.content == video[4:8]
    assert part.headers["content-range"] == f"bytes 4-7/{len(video)}"
    assert client.get(f"/api/assets/{uploaded['id']}/motion", headers={"Range": "bytes=999-"}).status_code == 416
    assert client.get(f"/api/assets/{uploaded['id']}").json()["motion"] is True


def test_upload_rejects_bad_source_fields(tmp_path: Path) -> None:
    client = TestClient(create_app(Settings(data_dir=str(_migrated_data_dir(tmp_path)), storage_backend="local")))
    files = {"file": ("a.txt", b"abc", "text/plain")}
    assert client.post("/api/assets/upload", files=files, data={"source_kind": "telegram"}).status_code == 400
    assert client.post("/api/assets/upload", files=files, data={"file_mtime_ms": "ayer"}).status_code == 400
    ok = client.post("/api/assets/upload", files=files, data={"source_kind": "share", "file_mtime_ms": "1700000000000"})
    assert ok.status_code == 200


def test_search_filters_by_device(gallery) -> None:  # type: ignore[no-untyped-def]
    client, _factory = gallery
    body = client.get("/api/search", params={"q": "asset", "device_id": "dev_pixel"}).json()
    assert {item["asset_id"] for item in body["items"]} == {"asset_c"}
    assert body["devices"] == [{"id": "dev_pixel", "name": "Pixel de Ana"}]
