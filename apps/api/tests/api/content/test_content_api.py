from __future__ import annotations

from pathlib import Path

from fastapi.testclient import TestClient
from tests.api.real_apps import (
    cached_path,
    create_vault,
    cut_network,
    make_remote_only,
    real_settings,
    restore_network,
    run_jobs_until,
    sign_in,
    uploaded,
)
from tests.integration.storage_pipeline.support import migrated_data_dir

from bento.application.content import FULL_FETCH_THRESHOLD_BYTES
from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app
from bento.interfaces.http.routes_content import CONTENT_SECURITY_POLICY

CONTENT = bytes(range(256)) * 600  # 153,600 bytes: many 4 KiB cipher segments
# Above the full-fetch threshold, so a remote-only original is read by ranges, never fetched whole into the cache.
LARGE_CONTENT = bytes(range(256)) * ((FULL_FETCH_THRESHOLD_BYTES + 1024 * 1024) // 256)


def _local_client(tmp_path: Path) -> TestClient:
    return TestClient(create_app(Settings(data_dir=str(migrated_data_dir(tmp_path)), storage_backend="local")))


def _vault_client(tmp_path: Path) -> tuple[TestClient, Settings, Path]:
    """An app signed in on the fake cloud with a vault of its own: uploaded originals go to the vault."""
    cloud = tmp_path / "cloud"
    settings = real_settings(tmp_path / "data", cloud)
    client = TestClient(create_app(settings))
    sign_in(client)
    create_vault(client)
    return client, settings, cloud


def _upload(client: TestClient, name: str = "clip.mp4", content: bytes = CONTENT, mime: str = "video/mp4") -> str:
    response = client.post("/api/assets/upload", files={"file": (name, content, mime)})
    assert response.status_code == 200, response.text
    return response.json()["id"]


def _make_remote_only(client: TestClient, settings: Settings, asset_id: str) -> str:
    run_jobs_until(client, settings, lambda: uploaded(settings, asset_id))
    return make_remote_only(settings, asset_id).id


def test_content_serves_local_files_with_ranges_and_headers(tmp_path: Path) -> None:
    client = _local_client(tmp_path)
    asset_id = _upload(client, "nota.txt", b"0123456789abcdef", "text/plain")
    url = f"/api/assets/{asset_id}/content"

    full = client.get(url)
    assert full.status_code == 200 and full.content == b"0123456789abcdef"
    assert full.headers["accept-ranges"] == "bytes"
    assert full.headers["content-type"].startswith("text/plain")
    assert full.headers["content-disposition"].startswith('inline; filename="nota.txt"')
    assert full.headers["x-content-type-options"] == "nosniff"
    assert "sandbox" in full.headers["content-security-policy"]

    part = client.get(url, headers={"Range": "bytes=2-5"})
    assert part.status_code == 206 and part.content == b"2345"
    assert part.headers["content-range"] == "bytes 2-5/16" and part.headers["content-length"] == "4"
    assert client.get(url, headers={"Range": "bytes=-3"}).content == b"def"
    assert client.get(url, headers={"Range": "bytes=10-"}).content == b"abcdef"
    assert client.get(url, headers={"Range": "bytes=15-99"}).headers["content-range"] == "bytes 15-15/16"
    assert client.get(url, headers={"Range": "bytes=0-1,4-5"}).status_code == 200

    for invalid in ("bytes=16-", "bytes=9-3", "bytes=x-1", "bytes=-0"):
        response = client.get(url, headers={"Range": invalid})
        assert response.status_code == 416, invalid
        assert response.headers["content-range"] == "bytes */16"

    head = client.head(url, headers={"Range": "bytes=0-3"})
    assert head.status_code == 206 and head.content == b"" and head.headers["content-length"] == "4"
    assert client.get("/api/assets/asset_missing/content").status_code == 404


def test_remote_only_content_streams_ranges_from_the_vault(tmp_path: Path, fake_login: None) -> None:
    client, settings, _ = _vault_client(tmp_path)
    asset_id = _upload(client, content=LARGE_CONTENT)
    blob_id = _make_remote_only(client, settings, asset_id)
    url = f"/api/assets/{asset_id}/content"
    size = len(LARGE_CONTENT)

    for start, end in ((0, 0), (4095, 4096), (8190, 8200), (100_000, 140_000), (size // 2 - 3, size // 2 + 70_000)):
        response = client.get(url, headers={"Range": f"bytes={start}-{end}"})
        assert response.status_code == 206
        assert response.content == LARGE_CONTENT[start : end + 1], (start, end)
        assert response.headers["content-range"] == f"bytes {start}-{end}/{size}"
        assert response.headers["content-type"] == "video/mp4"
    tail = client.get(url, headers={"Range": f"bytes={size - 7}-{size - 1}"})
    assert tail.status_code == 206 and tail.content == LARGE_CONTENT[-7:]
    assert cached_path(settings, blob_id) is None, "ranges are read from the vault, never fetched whole"

    whole = client.get(url)
    assert whole.status_code == 200 and whole.content == LARGE_CONTENT
    assert client.get(url, headers={"Range": f"bytes={size}-"}).status_code == 416
    assert cached_path(settings, blob_id) is None


def test_download_and_thumbnail_fetch_remote_blobs_lazily_into_the_cache(tmp_path: Path, fake_login: None) -> None:
    client, settings, cloud = _vault_client(tmp_path)
    asset_id = _upload(client, "informe.pdf", b"%PDF-1.4 " + CONTENT, "application/pdf")
    blob_id = _make_remote_only(client, settings, asset_id)

    download = client.get(f"/api/assets/{asset_id}/download")
    assert download.status_code == 200 and download.content == b"%PDF-1.4 " + CONTENT
    assert download.headers["cache-control"] == "no-store"
    assert download.headers["content-disposition"].startswith("attachment;")
    assert download.headers["x-content-type-options"] == "nosniff"
    assert download.headers["content-security-policy"] == CONTENT_SECURITY_POLICY
    cached = cached_path(settings, blob_id)
    assert cached is not None and cached.read_bytes() == b"%PDF-1.4 " + CONTENT

    cut_network(cloud)  # served from the cache the second time: the vault is unreachable now
    assert client.get(f"/api/assets/{asset_id}/content").content == b"%PDF-1.4 " + CONTENT

    assert client.get(f"/api/assets/{asset_id}/thumbnail").status_code == 404
    make_remote_only(settings, asset_id)
    restore_network(cloud)
    assert client.post("/api/account/logout").status_code == 200  # no session: the vault is not available
    unavailable = client.get(f"/api/assets/{asset_id}/download")
    assert unavailable.status_code == 503
    assert unavailable.json()["error"]["code"] == "storage_unavailable"
