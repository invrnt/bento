"""`bento addons`: list, install (waits for ready / error / timeout), remove, against `httpx.MockTransport`."""

from __future__ import annotations

import json
from collections.abc import Callable
from typing import Any

import httpx
import pytest
from tests.cli.conftest import CliResult
from tests.cli.test_cli_mock_flows import FakeApi, error

from bento.interfaces.cli.commands import addons as addons_module


@pytest.fixture(autouse=True)
def _fast_polling(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(addons_module, "POLL_SECONDS", 0.0)


def status(addon_id: str, state: str, **extra: Any) -> dict[str, Any]:
    return {
        "id": addon_id,
        "installed": state == "ready",
        "state": state,
        "source": "downloaded" if state == "ready" else "none",
        "bytes_done": 0,
        "bytes_total": 0,
        "error": None,
        **extra,
    }


def listing(*items: dict[str, Any]) -> dict[str, Any]:
    return {"items": list(items)}


def test_list_prints_items_as_json(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    items = [status("ocr", "ready", source="builtin"), status("llama-server", "not_installed")]
    api.on("GET", "/addons", listing(*items))
    result = mock_cli(["addons", "--json"], api)
    assert result.code == 0, result.stderr
    assert result.json == {"items": items}
    human = mock_cli(["addons", "list"], api)
    assert human.code == 0
    assert "llama-server" in human.stdout and "not installed" in human.stdout


def test_install_waits_until_ready_and_keeps_stdout_one_document(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    api.on("POST", "/addons/ocr/install", status("ocr", "downloading"))
    api.on(
        "GET",
        "/addons",
        listing(status("ocr", "downloading", bytes_done=10, bytes_total=100)),
        listing(status("ocr", "verifying", bytes_done=100, bytes_total=100)),
        listing(status("ocr", "ready", bytes_done=100, bytes_total=100)),
    )
    result = mock_cli(["addons", "install", "ocr", "--json"], api)
    assert result.code == 0, result.stderr
    assert result.json["state"] == "ready" and result.json["id"] == "ocr"
    assert len(api.calls("POST", "/addons/ocr/install")) == 1
    assert len(api.calls("GET", "/addons")) == 3
    events = [json.loads(line) for line in result.stderr.splitlines() if line.strip()]
    assert all(event["event"] == "addon_progress" for event in events)
    assert [event["state"] for event in events] == ["downloading", "downloading", "verifying", "ready"]


def test_install_error_exits_with_stable_code(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    api.on("POST", "/addons/llama-server/install", status("llama-server", "downloading"))
    api.on("GET", "/addons", listing(status("llama-server", "error", error="checksum missing for archive")))
    result = mock_cli(["addons", "install", "llama-server", "--json"], api)
    assert result.code == 1
    assert result.stdout == ""
    assert result.error["code"] == "addon_install_failed"
    assert result.error["details"]["error"] == "checksum missing for archive"
    assert result.error["details"]["addon"] == "llama-server"


def test_install_times_out(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    api.on("POST", "/addons/ocr/install", status("ocr", "downloading"))
    api.on("GET", "/addons", listing(status("ocr", "downloading", bytes_done=1, bytes_total=100)))
    result = mock_cli(["addons", "install", "ocr", "--timeout", "0.05", "--json"], api)
    assert result.code == 1
    assert result.error["code"] == "addon_install_timeout"


def test_install_no_wait_returns_post_status(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    api.on("POST", "/addons/ocr/install", status("ocr", "downloading"))
    result = mock_cli(["addons", "install", "ocr", "--no-wait", "--json"], api)
    assert result.code == 0, result.stderr
    assert result.json["state"] == "downloading"
    assert api.calls("GET", "/addons") == []


def test_install_already_ready_does_not_poll(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    api.on("POST", "/addons/ocr/install", status("ocr", "ready", source="builtin"))
    result = mock_cli(["addons", "install", "ocr", "--json"], api)
    assert result.code == 0 and result.json["source"] == "builtin"
    assert api.calls("GET", "/addons") == []


def test_remove_needs_confirmation_then_deletes(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    api.on("DELETE", "/addons/llama-server", status("llama-server", "not_installed"))
    refused = mock_cli(["addons", "remove", "llama-server", "--json"], api)
    assert refused.code == 2 and refused.error["code"] == "confirmation_required"
    assert api.calls("DELETE", "/addons/llama-server") == []
    result = mock_cli(["addons", "remove", "llama-server", "--yes", "--json"], api)
    assert result.code == 0, result.stderr
    assert result.json["state"] == "not_installed"
    assert len(api.calls("DELETE", "/addons/llama-server")) == 1


def test_unknown_addon_is_a_usage_error(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    result = mock_cli(["addons", "install", "ffmpeg", "--json"], api)
    assert result.code == 2 and result.error["code"] == "usage_error"
    assert api.requests == []


def test_backend_not_found_maps_to_exit_3(mock_cli: Callable[..., CliResult]) -> None:
    api = FakeApi()
    api.on("DELETE", "/addons/ocr", lambda _request: error(404, "addon_not_found"))
    result = mock_cli(["addons", "remove", "ocr", "--yes", "--json"], api)
    assert result.code == 3 and result.error["code"] == "addon_not_found"


def test_addons_are_in_the_catalog(mock_cli: Callable[..., CliResult]) -> None:
    document = mock_cli(["commands", "--json"], lambda request: httpx.Response(500)).json
    names = {command["name"]: command for command in document["commands"]}
    assert names["addons"]["default_subcommand"] == "list"
    install = {arg["name"]: arg for arg in names["addons install"]["args"]}
    assert install["addon"]["choices"] == ["ocr", "llama-server"]
    assert "--no-wait" in install
