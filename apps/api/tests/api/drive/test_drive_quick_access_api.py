"""Pinned folders and the Drive quick access (`docs/design/drive-explorer.md` § Backend)."""

from __future__ import annotations

from io import BytesIO
from pathlib import Path
from typing import Any

from fastapi.testclient import TestClient
from tests.api.assets.test_assets_api import _migrated_data_dir

from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app

REMOTE_STATES = {"remote", "uploading", "failed", "local_only"}


def _client(tmp_path: Path) -> TestClient:
    return TestClient(create_app(Settings(data_dir=str(_migrated_data_dir(tmp_path)))))


def _upload(client: TestClient, name: str, content: bytes, mime: str, **data: str) -> dict[str, Any]:
    response = client.post("/api/assets/upload", files={"file": (name, content, mime)}, data=data)
    assert response.status_code == 200, response.text
    return response.json()


def test_pin_appends_moves_unpins_and_shows_in_folder_responses(tmp_path: Path) -> None:
    client = _client(tmp_path)
    docs = client.post("/api/drive/folders", json={"name": "Docs"}).json()
    trips = client.post("/api/drive/folders", json={"name": "Viajes"}).json()
    assert docs["pin_position"] is None

    first = client.put(f"/api/drive/folders/{docs['id']}/pin")
    assert first.status_code == 200 and first.json()["pin_position"] == 1.0
    assert client.put(f"/api/drive/folders/{trips['id']}/pin", json={}).json()["pin_position"] == 2.0
    # Pinning again without a position keeps the place.
    assert client.put(f"/api/drive/folders/{docs['id']}/pin").json()["pin_position"] == 1.0

    moved = client.put(f"/api/drive/folders/{trips['id']}/pin", json={"position": 0.5}).json()
    assert moved["pin_position"] == 0.5
    pinned = client.get("/api/drive/quick-access").json()["pinned"]
    assert [item["folder"]["id"] for item in pinned] == [trips["id"], docs["id"]]

    listed = client.get("/api/drive/items").json()["items"]
    assert {item["id"]: item["folder"]["pin_position"] for item in listed} == {trips["id"]: 0.5, docs["id"]: 1.0}

    unpinned = client.delete(f"/api/drive/folders/{trips['id']}/pin")
    assert unpinned.status_code == 200 and unpinned.json()["pin_position"] is None
    assert client.delete(f"/api/drive/folders/{trips['id']}/pin").json()["pin_position"] is None
    assert [item["folder"]["id"] for item in client.get("/api/drive/quick-access").json()["pinned"]] == [docs["id"]]
    # After the last pinned one, whatever was unpinned meanwhile.
    assert client.put(f"/api/drive/folders/{trips['id']}/pin").json()["pin_position"] == 2.0

    invalid = client.put(f"/api/drive/folders/{docs['id']}/pin", json={"position": "first"})
    assert invalid.status_code == 422
    missing = client.put("/api/drive/folders/folder_missing/pin")
    assert missing.status_code == 404 and missing.json()["error"]["code"] == "folder_not_found"


def test_trashed_folders_cannot_be_pinned_and_leave_quick_access_keeping_their_position(tmp_path: Path) -> None:
    client = _client(tmp_path)
    docs = client.post("/api/drive/folders", json={"name": "Docs"}).json()
    client.put(f"/api/drive/folders/{docs['id']}/pin")

    trashed = client.delete(f"/api/drive/folders/{docs['id']}").json()
    assert trashed["deleted_at"] is not None and trashed["pin_position"] == 1.0
    assert client.get("/api/drive/quick-access").json()["pinned"] == []
    response = client.put(f"/api/drive/folders/{docs['id']}/pin")
    assert response.status_code == 404 and response.json()["error"]["code"] == "folder_not_found"


def test_quick_access_lists_live_drive_files_recent_and_starred_with_counts_and_states(tmp_path: Path) -> None:
    from PIL import Image

    client = _client(tmp_path)
    folder = client.post("/api/drive/folders", json={"name": "Docs"}).json()
    client.post("/api/drive/folders", json={"name": "Sub", "parent_id": folder["id"]})
    client.put(f"/api/drive/folders/{folder['id']}/pin")
    old = _upload(client, "old.txt", b"old", "text/plain", mode="drive", folder_id=folder["id"])
    new = _upload(client, "new.txt", b"new", "text/plain", mode="drive")
    gone = _upload(client, "gone.txt", b"gone", "text/plain", mode="drive")
    buffer = BytesIO()
    Image.new("RGB", (4, 4), "blue").save(buffer, format="JPEG")
    photo = _upload(client, "photo.jpg", buffer.getvalue(), "image/jpeg", mode="photos")
    client.post(f"/api/photos/{photo['id']}/favorite", json={"favorite": True})
    assert client.delete(f"/api/assets/{gone['id']}").status_code == 200
    starred = client.post(f"/api/photos/{old['id']}/favorite", json={"favorite": True})
    assert starred.status_code == 200 and starred.json()["favorite"] is True  # any kind, documents too

    body = client.get("/api/drive/quick-access").json()

    assert [(item["folder"]["id"], item["item_count"]) for item in body["pinned"]] == [(folder["id"], 2)]
    # Starring updates `updated_at`, so the starred file is the most recent one.
    assert [asset["id"] for asset in body["recent"]] == [old["id"], new["id"]]
    assert [asset["id"] for asset in body["starred"]] == [old["id"]]
    for asset in body["recent"] + body["starred"]:
        assert asset["mode"] == "drive"
        assert asset["locally_available"] is True and asset["offline_pinned"] is False
        assert asset["remote_state"] in REMOTE_STATES

    limited = client.get("/api/drive/quick-access", params={"recent_limit": 1, "starred_limit": 0}).json()
    assert [asset["id"] for asset in limited["recent"]] == [old["id"]]
    assert [asset["id"] for asset in limited["starred"]] == [old["id"]]  # clamped to at least 1
    assert len(client.get("/api/drive/quick-access", params={"recent_limit": 500}).json()["recent"]) == 2


def test_drive_items_assets_carry_their_remote_state(tmp_path: Path) -> None:
    client = _client(tmp_path)
    _upload(client, "a.txt", b"a", "text/plain")

    files = [item["asset"] for item in client.get("/api/drive/items").json()["items"] if item["type"] == "asset"]

    assert files and all(asset["remote_state"] in REMOTE_STATES for asset in files)
