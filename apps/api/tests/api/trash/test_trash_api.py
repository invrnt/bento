from __future__ import annotations

from pathlib import Path

from fastapi.testclient import TestClient
from tests.api.real_apps import (
    create_vault,
    original_ref,
    real_settings,
    remote_parts_exist,
    run_jobs_until,
    sign_in,
    uploaded,
)

from bento.interfaces.http.main import create_app


def test_delete_moves_to_trash_and_the_trash_id_restores_or_purges(tmp_path: Path, fake_login: None) -> None:
    cloud = tmp_path / "cloud"
    settings = real_settings(tmp_path / "data", cloud)
    client = TestClient(create_app(settings))
    sign_in(client)
    create_vault(client)

    asset = client.post(
        "/api/assets/upload", files={"file": ("foto.jpg", b"\xff\xd8\xff" + b"x" * 64, "image/jpeg")}
    ).json()
    folder = client.post("/api/drive/folders", json={"name": "Viejos"}).json()
    run_jobs_until(client, settings, lambda: uploaded(settings, asset["id"]))
    ref = original_ref(settings, asset["id"])
    assert ref is not None and ref.parts and all(remote_parts_exist(cloud, ref))

    assert client.delete(f"/api/assets/{asset['id']}").status_code == 200
    assert client.delete(f"/api/drive/folders/{folder['id']}").status_code == 200
    listing = client.get("/api/trash").json()
    assert listing["next_cursor"] is None
    items = {item["id"]: item for item in listing["items"]}
    assert set(items) == {asset["id"], folder["id"]}
    assert items[asset["id"]]["type"] == "asset" and items[asset["id"]]["name"] == "foto.jpg"
    assert items[asset["id"]]["thumbnail_url"] is None  # no thumbnail generated in this test
    assert items[folder["id"]] == {
        "id": folder["id"],
        "type": "folder",
        "name": "Viejos",
        "size_bytes": 0,
        "deleted_at": items[folder["id"]]["deleted_at"],
        "purge_at": items[folder["id"]]["purge_at"],
        "thumbnail_url": None,
    }
    assert client.get("/api/trash", params={"limit": 1}).json()["next_cursor"] == "1"

    assert client.post("/api/trash/restore", json={"ids": [asset["id"]]}).json() == {"restored": 1}
    assert client.get(f"/api/assets/{asset['id']}").status_code == 200

    client.delete(f"/api/assets/{asset['id']}")
    purged = client.post("/api/trash/purge", json={"ids": [asset["id"]]}).json()
    assert purged == {"purged": 1, "deferred": []}
    assert not any(remote_parts_exist(cloud, ref)), "the purge deleted the original from the vault"
    assert client.get(f"/api/assets/{asset['id']}/content").status_code == 404
    assert client.post("/api/trash/empty").json() == {"purged": 1, "deferred": []}
    assert client.get("/api/trash").json() == {"items": [], "next_cursor": None}
