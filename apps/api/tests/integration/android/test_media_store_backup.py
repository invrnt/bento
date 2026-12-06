"""Phone backup from MediaStore buckets through the real backup service, with a fake MediaStoreSource bridge."""

from __future__ import annotations

import asyncio
import os
from collections.abc import Iterator
from datetime import UTC, datetime
from pathlib import Path

import pytest
from fastapi.testclient import TestClient
from sqlalchemy import select, update
from tests.integration.storage_pipeline.support import RemoteSwitch, migrated_data_dir, pipeline_for
from tests.unit.android.bridge_fakes import FakeDeviceConditions, FakeMediaStoreSource, FakeNotifier

from bento.adapters.android.host import AndroidHost
from bento.domain.backup import BackupFileState
from bento.domain.storage import StorageBackend
from bento.infrastructure import services
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import AssetModel, AssetSourceModel, BackupFileModel, BlobRefModel, FolderModel
from bento.interfaces.http.main import create_app


@pytest.fixture
def phone(tmp_path: Path) -> Iterator[tuple[TestClient, object, FakeMediaStoreSource]]:
    store = FakeMediaStoreSource(tmp_path / "media")
    store.add_bucket("cam", "Camera", "DCIM/Camera/")
    store.add_bucket("wa", "WhatsApp Images", "Pictures/WhatsApp/")
    store.add_bucket("empty", "Empty", "Empty/")
    notifier = FakeNotifier()
    store.notifier = notifier  # type: ignore[attr-defined]
    services.install_android_host(
        AndroidHost.from_bridges({"media_store": store, "conditions": FakeDeviceConditions(), "notifier": notifier})
    )
    data_dir = migrated_data_dir(tmp_path)
    components = pipeline_for(
        data_dir, RemoteSwitch(None), storage_backend="local", platform="android", device_name="Pixel 7a"
    )
    from bento.infrastructure.settings import Settings

    app = create_app(
        Settings(data_dir=str(data_dir), platform="android", device_name="Pixel 7a", storage_backend="local")
    )
    app.state.storage_pipeline = components
    try:
        yield TestClient(app), components, store
    finally:
        services.install_android_host(None)


def _files(components: object) -> dict[str, BackupFileModel]:
    with session_scope(components.session_factory) as session:  # type: ignore[attr-defined]
        return {model.source_key: model for model in session.scalars(select(BackupFileModel))}


def test_media_store_buckets_back_up_with_dedupe_edits_removals_and_free_up_space(phone) -> None:  # type: ignore[no-untyped-def]
    client, components, store = phone
    backup = components.backup
    first = store.add("cam", "IMG_0001.jpg", b"\xff\xd8 first photo")
    second = store.add("cam", "IMG_0002.jpg", b"\xff\xd8 second photo")
    already = store.add("cam", "IMG_0003.jpg", b"\xff\xd8 already in the vault")
    store.add("wa", "IMG-WA0001.jpg", b"\xff\xd8 whatsapp")

    suggestions = client.get("/api/backup/suggestions").json()["items"]
    assert [
        (s["kind"], s["bucket_id"], s["bucket_kind"], s["count"], s["recommended"], s["is_new"]) for s in suggestions
    ] == [
        ("media_store", "cam", "camera", 3, True, False),
        ("media_store", "wa", "messaging", 1, False, False),
    ]
    assert suggestions[0]["size_bytes"] == sum(
        len(c) for c in (b"\xff\xd8 first photo", b"\xff\xd8 second photo", b"\xff\xd8 already in the vault")
    )

    # The same bytes already uploaded from elsewhere: linked, never uploaded twice.
    existing = client.post(
        "/api/assets/upload", files={"file": ("dup.jpg", b"\xff\xd8 already in the vault", "image/jpeg")}
    ).json()

    created = client.post("/api/backup/sources", json={"kind": "media_store", "bucket_id": "cam"})
    assert created.status_code == 200, created.text
    source = created.json()
    assert (source["kind"], source["bucket_id"], source["label"], source["path"], source["bucket_kind"]) == (
        "media_store",
        "cam",
        "Camera",
        "media_store:cam",
        "camera",
    )
    assert client.post("/api/backup/sources", json={"kind": "media_store", "bucket_id": "cam"}).status_code == 400
    assert client.post("/api/backup/sources", json={"kind": "media_store", "bucket_id": "nope"}).status_code == 400

    async def run() -> None:
        summary = await backup.scan_source(source["id"])
        assert summary.queued == 3 and summary.full
        assert await backup.upload_pending() == 3

    asyncio.run(run())
    # Preparing files reports nothing by itself: the worker reports real upload progress (ActivityService).
    assert not [e for e in store.notifier.events if e[0].startswith("transfer_")]  # type: ignore[attr-defined]
    files = _files(components)
    assert {key: model.state for key, model in files.items()} == {str(i): "done" for i in (first, second, already)}
    assert files[str(already)].asset_id == existing["id"]
    with session_scope(components.session_factory) as session:
        assets = {model.id: model for model in session.scalars(select(AssetModel))}
        folders = {model.id: model for model in session.scalars(select(FolderModel))}
        sources = list(session.scalars(select(AssetSourceModel)))
    assert len(assets) == 3
    assert "Del teléfono" not in {folder.name for folder in folders.values()}
    photo = assets[files[str(first)].asset_id]
    assert photo.origin == "device" and photo.placement == "auto"
    month = folders[photo.folder_id]
    assert month.name.startswith("2024-03 ") and folders[month.parent_id].name == "2024"
    assert photo.taken_at is not None and photo.taken_at.replace(tzinfo=UTC) == datetime.fromtimestamp(
        1_709_633_472, UTC
    )
    linked = [row for row in sources if row.asset_id == existing["id"]]
    assert [(row.kind, row.label, row.bucket_kind) for row in linked if row.kind == "phone_folder"] == [
        ("phone_folder", "Camera", "camera")
    ]
    for descriptor in store.opened:  # every adopted fd is closed (its number may since be reused, e.g. by SQLite)
        try:
            target = os.readlink(f"/proc/self/fd/{descriptor}")
        except OSError:
            continue
        assert not target.startswith(str(store.root))

    # Incremental: an in-place edit (new generation, new bytes) becomes one item, the old one in the trash.
    store.edit(second, b"\xff\xd8 second photo, edited")
    previous_second = files[str(second)].asset_id

    async def rescan() -> None:
        summary = await backup.scan_source(source["id"])
        assert (summary.queued, summary.full) == (1, False)
        assert await backup.upload_pending() == 1

    asyncio.run(rescan())
    files = _files(components)
    assert files[str(second)].asset_id not in {previous_second, existing["id"]}
    with session_scope(components.session_factory) as session:
        old = session.get(AssetModel, previous_second)
    assert old is not None and old.deleted_at is not None and old.replaced_by == files[str(second)].asset_id

    # Removals are only seen by the full reconcile (the generation diff reports no deletions).
    store.remove(first)

    async def reconcile() -> None:
        summary = await backup.scan_source(source["id"], full=True)
        assert (summary.queued, summary.removed) == (0, 1)

    asyncio.run(reconcile())
    assert set(_files(components)) == {str(second), str(already)}

    # Free up space: only originals with a confirmed remote copy whose sha256 matches the phone file.
    assert client.get("/api/backup/free-up-space/preview").json() == {"items": [], "total_bytes": 0, "count": 0}
    verified_asset = files[str(second)].asset_id
    with session_scope(components.session_factory) as session:
        session.execute(
            update(BlobRefModel)
            .where(BlobRefModel.asset_id == verified_asset)
            .values(backend=StorageBackend.TELEGRAM.value)
        )
    preview = client.get("/api/backup/free-up-space/preview").json()
    assert preview["count"] == 1 and preview["items"][0] == {
        "asset_id": verified_asset,
        "media_id": str(second),
        "size_bytes": len(b"\xff\xd8 second photo, edited"),
    }
    store.remove(second)  # the system delete request removed it
    confirmed = client.post("/api/backup/free-up-space/confirm", json={"media_ids": [str(second), str(already)]})
    assert confirmed.json() == {"freed": 1}  # `already` has no verified remote copy
    assert _files(components)[str(second)].state == BackupFileState.FREED.value

    async def after_free() -> None:
        summary = await backup.scan_source(source["id"], full=True)
        assert (summary.queued, summary.removed) == (0, 0)  # freed rows survive the vanished check

    asyncio.run(after_free())
    assert client.get(f"/api/assets/{verified_asset}").status_code == 200  # the asset stays

    status = client.get("/api/backup/status").json()
    assert set(status) == {
        "pending",
        "waiting",
        "uploaded_today",
        "last_backup_at",
        "partial_access",
        "location_access",
    }
    assert set(status["waiting"]) >= {"wifi", "charging", "battery"}
    assert status["location_access"] is True and status["partial_access"] is False
    run_now = client.post("/api/backup/run-now")
    assert run_now.status_code == 202 and run_now.json()["accepted"] is True


def test_trashed_photo_seen_again_is_not_duplicated_nor_restored(phone) -> None:  # type: ignore[no-untyped-def]
    client, components, store = phone
    backup = components.backup
    trashed = client.post("/api/assets/upload", files={"file": ("t.jpg", b"\xff\xd8 trashed", "image/jpeg")}).json()
    assert client.delete(f"/api/assets/{trashed['id']}").status_code in (200, 204)
    media_id = store.add("cam", "IMG_T.jpg", b"\xff\xd8 trashed")
    source = client.post("/api/backup/sources", json={"kind": "media_store", "bucket_id": "cam"}).json()

    async def run() -> None:
        await backup.scan_source(source["id"])
        assert await backup.upload_pending() == 1

    asyncio.run(run())
    assert _files(components)[str(media_id)].asset_id == trashed["id"]
    with session_scope(components.session_factory) as session:
        assert len(list(session.scalars(select(AssetModel)))) == 1
        assert session.get(AssetModel, trashed["id"]).deleted_at is not None


def test_camera_auto_since_and_videos(phone) -> None:  # type: ignore[no-untyped-def]
    client, components, store = phone
    backup = components.backup
    store.add("cam", "IMG_1.jpg", b"\xff\xd8 cam")
    store.add("cam", "VID_1.mp4", b"\x00\x00\x00\x18ftypmp42 clip", mime="video/mp4")
    old = store.add("wa", "IMG-WA-old.jpg", b"\xff\xd8 old", taken_ms=1_600_000_000_000)
    new = store.add("wa", "IMG-WA-new.jpg", b"\xff\xd8 new", taken_ms=1_800_000_000_000)

    assert client.patch("/api/backup/policy", json={"include_videos": False}).json()["include_videos"] is False
    wa = client.post(
        "/api/backup/sources", json={"kind": "media_store", "bucket_id": "wa", "since_ms": 1_700_000_000_000}
    ).json()
    assert wa["since_ms"] == 1_700_000_000_000

    async def run() -> None:
        await backup.scan_source(wa["id"])

    asyncio.run(run())
    listed = {item["bucket_id"]: item for item in client.get("/api/backup/sources").json()["items"]}
    assert set(listed) == {"cam", "wa"}  # the camera bucket was added by camera_auto
    assert listed["cam"]["enabled"] is True and listed["cam"]["bucket_kind"] == "camera"
    states = {key: (row.state, row.error_code) for key, row in _files(components).items()}
    assert states[str(old)] == ("skipped", "before_since") and states[str(new)][0] == "pending"
    assert sorted(state for state, _ in states.values()).count("skipped") == 2  # old WhatsApp + the video


def test_media_sources_need_a_media_library(tmp_path: Path) -> None:
    data_dir = migrated_data_dir(tmp_path)
    components = pipeline_for(data_dir, RemoteSwitch(None), storage_backend="local")
    from bento.infrastructure.settings import Settings

    app = create_app(Settings(data_dir=str(data_dir), storage_backend="local"))
    app.state.storage_pipeline = components
    client = TestClient(app)
    rejected = client.post("/api/backup/sources", json={"kind": "media_store", "bucket_id": "cam"})
    assert rejected.status_code == 400 and rejected.json()["error"]["details"]["reason"] == "media_store_unavailable"
    status = client.get("/api/backup/status").json()
    assert status["waiting"] == {"offline": 0, "thermal": 0, "battery": 0, "charging": 0, "wifi": 0}
    assert client.get("/api/backup/free-up-space/preview").json()["count"] == 0
