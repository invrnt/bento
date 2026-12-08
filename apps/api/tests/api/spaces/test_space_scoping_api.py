"""Space scoping of the existing routes (`api/shared-spaces-contract.md` § 3): only the personal space exists."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from fastapi.testclient import TestClient
from sqlalchemy import update
from tests.integration.storage_pipeline.support import RemoteSwitch, migrated_data_dir, pipeline_for

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import FolderModel
from bento.adapters.sync import configure_change_capture
from bento.infrastructure.services import reset_services
from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app

LISTING_ROUTES = (
    ("/api/drive/items", {}),
    ("/api/drive/tree", {}),
    ("/api/drive/quick-access", {}),
    ("/api/photos/timeline", {}),
    ("/api/photos/timeline/index", {}),
    ("/api/photos/memories", {"today": "2026-12-08"}),
    ("/api/photos/albums", {}),
    ("/api/trash", {}),
    ("/api/search", {"q": "factura"}),
    ("/api/activity", {}),
)
ALL_SPACES_ROUTES = ("/api/search", "/api/activity")

Library = tuple[TestClient, Any]


@pytest.fixture
def library(tmp_path: Path) -> Iterator[Library]:
    reset_services()
    data_dir = migrated_data_dir(tmp_path)
    components = pipeline_for(data_dir, RemoteSwitch(None), storage_backend="local")
    app = create_app(Settings(data_dir=str(data_dir), storage_backend="local"))
    app.state.storage_pipeline = components
    try:
        yield TestClient(app), components
    finally:
        reset_services()
        configure_change_capture(False)


@pytest.mark.parametrize(("path", "params"), LISTING_ROUTES)
def test_listing_routes_accept_the_personal_space(library: Library, path: str, params: dict[str, str]) -> None:
    client, _components = library
    assert client.get(path, params=params).status_code == 200
    assert client.get(path, params={**params, "space": "personal"}).status_code == 200


@pytest.mark.parametrize(("path", "params"), LISTING_ROUTES)
def test_listing_routes_reject_an_unknown_space(library: Library, path: str, params: dict[str, str]) -> None:
    client, _components = library
    response = client.get(path, params={**params, "space": "spc_x"})
    assert response.status_code == 404
    error = response.json()["error"]
    assert error["code"] == "space_not_found"
    assert error["details"] == {"space_id": "spc_x"}
    assert error["request_id"]


@pytest.mark.parametrize(("path", "params"), LISTING_ROUTES)
def test_only_search_and_activity_accept_all_spaces(library: Library, path: str, params: dict[str, str]) -> None:
    client, _components = library
    response = client.get(path, params={**params, "space": "all"})
    if path in ALL_SPACES_ROUTES:
        assert response.status_code == 200
        # With only the personal space mounted, `all` is the personal space.
        assert response.json() == client.get(path, params=params).json()
    else:
        assert response.status_code == 404
        assert response.json()["error"]["code"] == "space_not_found"


def test_creating_routes_reject_an_unknown_space(library: Library) -> None:
    client, _components = library
    file = {"file": ("nota.txt", b"hola", "text/plain")}
    responses = {
        "upload": client.post("/api/assets/upload", files=file, data={"space_id": "spc_x"}),
        "folder": client.post("/api/drive/folders", json={"name": "Docs", "space_id": "spc_x"}),
        "album": client.post("/api/photos/albums", json={"title": "Viaje", "space_id": "spc_x"}),
        "android_import": client.post("/api/android/imports", json={"items": [{"fd_handle": 1}], "space_id": "spc_x"}),
        "telegram_import": client.post("/api/telegram/import", json={"chat_id": 1, "all": True, "space_id": "spc_x"}),
        "backup_source": client.post("/api/backup/sources", json={"path": "/tmp", "space_id": "spc_x"}),
    }
    for name, response in responses.items():
        assert response.status_code == 404, name
        assert response.json()["error"]["code"] == "space_not_found", name
    assert client.get("/api/drive/items").json()["items"] == []  # nothing was created
    assert client.get("/api/photos/albums").json()["items"] == []


def test_dtos_carry_the_personal_space(library: Library, tmp_path: Path) -> None:
    client, _components = library
    folder = client.post("/api/drive/folders", json={"name": "Docs", "space_id": "personal"})
    assert folder.status_code == 200 and folder.json()["space_id"] == "personal"
    child = client.post(
        "/api/drive/folders", json={"name": "2026", "parent_id": folder.json()["id"], "space_id": "personal"}
    )
    assert child.status_code == 200 and child.json()["space_id"] == "personal"
    upload = client.post(
        "/api/assets/upload",
        files={"file": ("factura.txt", b"factura de luz", "text/plain")},
        data={"folder_id": folder.json()["id"], "space_id": "personal"},
    )
    assert upload.status_code == 200 and upload.json()["space_id"] == "personal"
    asset_id = upload.json()["id"]
    assert client.get(f"/api/assets/{asset_id}").json()["space_id"] == "personal"

    album = client.post("/api/photos/albums", json={"title": "Viaje", "space_id": "personal"})
    assert album.status_code == 200 and album.json()["space_id"] == "personal"
    assert client.get("/api/photos/albums").json()["items"][0]["space_id"] == "personal"

    items = client.get("/api/drive/items", params={"folder_id": folder.json()["id"], "space": "personal"}).json()
    by_type = {item["type"]: item for item in items["items"]}
    assert by_type["folder"]["folder"]["space_id"] == "personal"
    assert by_type["asset"]["asset"]["space_id"] == "personal"

    source_dir = tmp_path / "Imágenes"
    source_dir.mkdir()
    source = client.post("/api/backup/sources", json={"path": str(source_dir), "space_id": "personal"})
    assert source.status_code == 200 and source.json()["space_id"] == "personal"
    patched = client.patch(f"/api/backup/sources/{source.json()['id']}", json={"enabled": False, "space_id": "spc_x"})
    assert patched.status_code == 404 and patched.json()["error"]["code"] == "space_not_found"
    patched = client.patch(
        f"/api/backup/sources/{source.json()['id']}", json={"enabled": False, "space_id": "personal"}
    )
    assert patched.status_code == 200 and patched.json()["space_id"] == "personal"
    assert client.get("/api/backup/sources").json()["items"][0]["space_id"] == "personal"


def test_a_parent_in_another_space_is_a_space_mismatch(library: Library) -> None:
    client, components = library
    parent = client.post("/api/drive/folders", json={"name": "Familia"}).json()
    with session_scope(components.session_factory) as session:  # as if it lived in a shared space
        session.execute(update(FolderModel).where(FolderModel.id == parent["id"]).values(space_id="spc_family"))

    folder = client.post(
        "/api/drive/folders", json={"name": "Fotos", "parent_id": parent["id"], "space_id": "personal"}
    )
    assert folder.status_code == 400
    assert folder.json()["error"]["code"] == "space_mismatch"
    assert folder.json()["error"]["details"] == {"space_id": "personal", "parent_space_id": "spc_family"}

    upload = client.post(
        "/api/assets/upload",
        files={"file": ("nota.txt", b"hola", "text/plain")},
        data={"folder_id": parent["id"], "space_id": "personal"},
    )
    assert upload.status_code == 400 and upload.json()["error"]["code"] == "space_mismatch"


def test_sync_status_lists_the_personal_space(library: Library) -> None:
    client, _components = library
    body = client.get("/api/sync/status").json()
    assert body["spaces"] == [
        {
            "space_id": "personal",
            "state": body["state"],
            "pending_ops": body["pending_ops"],
            "last_pull_at": body["last_pull_at"],
            "bootstrap": body["bootstrap"],
            "error": body["error"],
        }
    ]
