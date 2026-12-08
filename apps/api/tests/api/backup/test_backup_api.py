from __future__ import annotations

from pathlib import Path

import pytest
from fastapi.testclient import TestClient
from tests.integration.storage_pipeline.support import RemoteSwitch, migrated_data_dir, pipeline_for

from bento.adapters.backup.suggestions import OsBackupSuggestions
from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app


def _client(tmp_path: Path) -> tuple[TestClient, object]:
    data_dir = migrated_data_dir(tmp_path)
    components = pipeline_for(data_dir, RemoteSwitch(None), storage_backend="local")
    app = create_app(Settings(data_dir=str(data_dir), storage_backend="local"))
    app.state.storage_pipeline = components
    return TestClient(app), components


def test_backup_sources_crud_and_validation(tmp_path: Path) -> None:
    client, components = _client(tmp_path)
    folder = tmp_path / "Imágenes"
    folder.mkdir()

    created = client.post("/api/backup/sources", json={"path": str(folder)})
    assert created.status_code == 200
    body = created.json()
    assert set(body) == {
        "id",
        "path",
        "label",
        "enabled",
        "state",
        "files_total",
        "files_done",
        "files_pending",
        "bytes_pending",
        "last_scan_at",
        "error",
        "kind",
        "bucket_id",
        "bucket_kind",
        "since_ms",
        "one_shot",
        "space_id",
    }
    assert body["space_id"] == "personal"
    assert body["kind"] == "folder" and body["bucket_id"] is None and body["one_shot"] is False
    assert body["label"] == "Imágenes" and body["enabled"] is True and body["state"] == "scanning"

    for path, reason in (
        (str(folder), "duplicate"),
        (str(tmp_path), "overlap"),
        (str(tmp_path / "nope"), "not_found"),
        (str(components.data_dir), "inside_data_dir"),
        ("relative/dir", "not_absolute"),
        (tmp_path.anchor, "filesystem_root"),
    ):
        rejected = client.post("/api/backup/sources", json={"path": path})
        assert rejected.status_code == 400, path
        assert rejected.json()["error"]["code"] == "backup_source_invalid"
        assert rejected.json()["error"]["details"] == {"reason": reason}

    patched = client.patch(f"/api/backup/sources/{body['id']}", json={"enabled": False, "label": "Fotos"})
    assert patched.json()["enabled"] is False and patched.json()["label"] == "Fotos"
    assert patched.json()["state"] == "paused"
    since = client.patch(f"/api/backup/sources/{body['id']}", json={"since_ms": 1_700_000_000_000})
    assert since.json()["since_ms"] == 1_700_000_000_000 and since.json()["label"] == "Fotos"
    cleared = client.patch(f"/api/backup/sources/{body['id']}", json={"since_ms": None})
    assert cleared.json()["since_ms"] is None
    assert client.patch(f"/api/backup/sources/{body['id']}", json={"since_ms": -1}).status_code == 422
    assert client.post(f"/api/backup/sources/{body['id']}/scan").json()["id"] == body["id"]
    assert [item["id"] for item in client.get("/api/backup/sources").json()["items"]] == [body["id"]]
    assert client.delete(f"/api/backup/sources/{body['id']}").json() == {"removed": True}
    assert client.get("/api/backup/sources").json() == {"items": []}
    missing = client.delete("/api/backup/sources/bsrc_missing")
    assert missing.status_code == 404 and missing.json()["error"]["code"] == "backup_source_not_found"


def test_backup_policy_and_power(tmp_path: Path) -> None:
    client, _ = _client(tmp_path)

    assert client.get("/api/backup/policy").json() == {
        "paused": False,
        "pause_on_battery": True,
        "bandwidth_limit_kbps": 0,
        "on_battery": False,
        "effective_paused": False,
        "camera_auto": True,
        "include_videos": True,
    }
    on_battery = client.post("/api/backup/power", json={"on_battery": True}).json()
    assert on_battery["on_battery"] is True and on_battery["effective_paused"] is True
    patched = client.patch("/api/backup/policy", json={"pause_on_battery": False, "bandwidth_limit_kbps": 2048}).json()
    assert patched["effective_paused"] is False and patched["bandwidth_limit_kbps"] == 2048
    assert client.patch("/api/backup/policy", json={"paused": True}).json()["effective_paused"] is True
    assert client.patch("/api/backup/policy", json={"bandwidth_limit_kbps": -1}).status_code == 422
    flags = client.patch("/api/backup/policy", json={"camera_auto": False, "include_videos": False}).json()
    assert (flags["camera_auto"], flags["include_videos"]) == (False, False)
    assert client.get("/api/backup/policy").json()["include_videos"] is False
    values = client.get("/api/settings/values").json()["values"]
    assert values["backup_bandwidth_limit_kbps"]["value"] == 2048
    assert values["backup_pause_on_battery"]["value"] is False


def test_backup_suggestions_list_existing_folders(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    home = tmp_path / "home"
    (home / "Documents").mkdir(parents=True)
    # The process environment points at the fake home too, for a backend that reads it (the Rust engine).
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.delenv("XDG_CONFIG_HOME", raising=False)
    client, components = _client(tmp_path)
    components.backup._suggestions = OsBackupSuggestions(home=home, platform="darwin", environ={})

    assert client.get("/api/backup/suggestions").json() == {
        "items": [
            {
                "path": str((home / "Documents").resolve()),
                "label": "Documents",
                "kind": "documents",
                "bucket_id": None,
                "bucket_kind": None,
                "count": None,
                "size_bytes": None,
                "recommended": False,
                "is_new": False,
            }
        ]
    }
    assert client.post("/api/backup/suggestions/ack").json() == {"acknowledged": 0}


def test_import_once_scans_uploads_and_removes_the_source(tmp_path: Path) -> None:
    import asyncio

    client, components = _client(tmp_path)
    folder = tmp_path / "USB"
    (folder / "viaje").mkdir(parents=True)
    (folder / "viaje" / "nota.txt").write_text("hola")
    created = client.post("/api/backup/import-once", json={"path": str(folder)})
    assert created.status_code == 200, created.text
    source = created.json()
    assert source["one_shot"] is True and source["label"] == "USB"
    backup = components.backup  # type: ignore[attr-defined]
    backup._settle_seconds = 0

    async def run() -> None:
        assert (await backup.scan_source(source["id"])).queued == 1
        assert await backup.upload_pending() == 1

    asyncio.run(run())
    assert client.get("/api/backup/sources").json() == {"items": []}  # files stay, the source goes


def test_every_backup_route_declares_a_response_model(tmp_path: Path) -> None:
    client, _ = _client(tmp_path)
    paths = client.get("/openapi.json").json()["paths"]
    expected = {
        ("/api/backup/sources", "get"): "BackupSourcesResponse",
        ("/api/backup/sources", "post"): "BackupSourceResponse",
        ("/api/backup/import-once", "post"): "BackupSourceResponse",
        ("/api/backup/suggestions", "get"): "BackupSuggestionsResponse",
        ("/api/backup/policy", "get"): "BackupPolicyResponse",
        ("/api/backup/status", "get"): "BackupStatusResponse",
        ("/api/backup/free-up-space/preview", "get"): "FreeUpSpacePreviewResponse",
    }
    for (path, method), name in expected.items():
        schema = paths[path][method]["responses"]
        ok = schema.get("200") or schema.get("202")
        assert ok["content"]["application/json"]["schema"]["$ref"].endswith(f"/{name}"), (path, method)
    for path, operations in paths.items():
        if path.startswith("/api/backup/"):
            for method, operation in operations.items():
                ok = operation["responses"].get("200") or operation["responses"].get("202")
                assert "$ref" in ok["content"]["application/json"]["schema"], (path, method)
