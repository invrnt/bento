from __future__ import annotations

import asyncio
import hashlib
import io
import json
import stat
import sys
import tarfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from bento.adapters.ocr.rapid import RapidOCRAdapter
from bento.adapters.runtime.addon_manager import (
    RuntimeAddonManager,
    addon_archive_name,
    addon_executable_name,
    downloaded_addon_binary,
)
from bento.adapters.runtime.llama_server_process import resolve_llama_server_binary
from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app


def _make_tar_gz(files: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for name, data in files.items():
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(data))
    return buf.getvalue()


class _StaticServer:
    def __init__(self, payloads: dict[str, bytes]) -> None:
        self._payloads = payloads
        self._server = HTTPServer(("127.0.0.1", 0), self._handler())
        self.base_url = f"http://127.0.0.1:{self._server.server_port}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def _handler(self):
        payloads = self._payloads

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                key = self.path.lstrip("/")
                data = payloads.get(key)
                if data is None:
                    self.send_response(404)
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, format: str, *args: object) -> None:
                return None

        return Handler

    def __enter__(self) -> _StaticServer:
        self._thread.start()
        return self

    def __exit__(self, *args: object) -> None:
        self._server.shutdown()
        self._server.server_close()


def test_addon_manager_downloads_verifies_extracts_and_removes(tmp_path: Path) -> None:
    archive_name = addon_archive_name("llama-server")
    exec_name = addon_executable_name("llama-server")
    archive_bytes = _make_tar_gz({f"llama-server/{exec_name}": b"#!/bin/sh\necho ok\n"})
    digest = hashlib.sha256(archive_bytes).hexdigest()
    sums = f"{digest}  {archive_name}\n".encode()

    with _StaticServer({archive_name: archive_bytes, "SHA256SUMS": sums}) as server:
        manager = RuntimeAddonManager(tmp_path, base_url=server.base_url)
        status = asyncio.run(manager.install("llama-server"))

    assert status.installed is True
    assert status.state == "ready"
    assert status.source == "downloaded"
    binary = downloaded_addon_binary(tmp_path, "llama-server")
    assert binary is not None and binary.is_file()
    assert resolve_llama_server_binary(environ={}, frozen_root="", data_dir=tmp_path) == binary

    removed = manager.remove("llama-server")
    assert removed.state == "not_installed"
    assert downloaded_addon_binary(tmp_path, "llama-server") is None


def test_addon_manager_rejects_checksum_mismatch(tmp_path: Path) -> None:
    archive_name = addon_archive_name("llama-server")
    exec_name = addon_executable_name("llama-server")
    archive_bytes = _make_tar_gz({f"llama-server/{exec_name}": b"#!/bin/sh\necho ok\n"})
    bad_sums = f"{'0' * 64}  {archive_name}\n".encode()

    with _StaticServer({archive_name: archive_bytes, "SHA256SUMS": bad_sums}) as server:
        manager = RuntimeAddonManager(tmp_path, base_url=server.base_url)
        status = asyncio.run(manager.install("llama-server"))

    assert status.installed is False
    assert status.state == "error"
    assert "SHA-256" in (status.error or "")
    assert downloaded_addon_binary(tmp_path, "llama-server") is None


def test_rapid_ocr_adapter_delegates_to_downloaded_helper(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    helper = tmp_path / "bento-ocr"
    helper.write_text(
        f"#!{sys.executable}\n"
        "import json\n"
        "print(json.dumps({'lines': [{'text': 'Factura 2026', 'confidence': 0.98}]}))\n",
        encoding="utf-8",
    )
    helper.chmod(helper.stat().st_mode | stat.S_IXUSR)

    adapter = RapidOCRAdapter(binary=helper)
    monkeypatch.setattr(adapter, "_load_engine", lambda: (_ for _ in ()).throw(ModuleNotFoundError("rapidocr")))

    assert asyncio.run(adapter.is_enabled()) is True
    blocks = asyncio.run(adapter.extract_text("ast_1", str(tmp_path / "img.jpg")))
    assert len(blocks) == 1
    assert blocks[0].text == "Factura 2026"
    assert blocks[0].confidence == pytest.approx(0.98)


def test_addons_http_routes_list_and_reject_unknown(tmp_path: Path) -> None:
    app = create_app(Settings(data_dir=str(tmp_path)))
    client = TestClient(app)

    listed = client.get("/api/addons")
    assert listed.status_code == 200
    ids = {item["id"] for item in listed.json()["items"]}
    assert ids == {"ocr", "llama-server"}

    missing = client.post("/api/addons/unknown/install")
    assert missing.status_code == 404


def test_addon_manager_imports_without_httpx() -> None:
    """Android APKs do not bundle httpx; importing the HTTP/addon modules must not require it."""
    import subprocess

    script = (
        "import sys; sys.modules['httpx'] = None; "
        "import bento.adapters.runtime.addon_manager, bento.interfaces.http.routes_addons"
    )
    proc = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True, check=False)
    assert proc.returncode == 0, proc.stderr
