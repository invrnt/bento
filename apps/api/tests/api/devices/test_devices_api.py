"""Device endpoints: list, rename, remove with the mandatory new recovery kit."""

from __future__ import annotations

import asyncio
import re
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path

import pytest
from fastapi.testclient import TestClient
from tests.integration.db.support import migrated_session_factory
from tests.integration.pairing.pairing_support import PairingDevice, make_pairing_device

from bento.adapters.db.engine import create_session_factory, sqlite_url
from bento.adapters.fake_telegram import FAKE_LOGIN_CODE
from bento.adapters.repositories.devices import SQLiteDeviceRepository
from bento.application.devices import telegram_device_model
from bento.application.pairing import b64url_encode
from bento.domain.devices import Device, DevicePlatform
from bento.domain.security import VaultKeyring
from bento.infrastructure.mtproto import wiring
from bento.infrastructure.runtime import reset_telegram_runtime
from bento.infrastructure.services import reset_services
from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app
from bento.interfaces.http.qr import recovery_qr_matrix
from bento.ports.key_store import DEVICE_IDENTITY, VAULT_KEYRING

RECOVERY_CODE = re.compile(r"^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){8}$")


@pytest.fixture(autouse=True)
def _fresh(monkeypatch: pytest.MonkeyPatch) -> Iterator[None]:
    monkeypatch.setenv("BENTO_FAKE_TELEGRAM_MANUAL_LOGIN", "1")
    monkeypatch.delenv("BENTO_FAKE_TELEGRAM_2FA", raising=False)
    reset_telegram_runtime()
    reset_services()
    yield
    reset_telegram_runtime()
    reset_services()


@dataclass
class Host:
    """The app under test: signed in over HTTP, first device of a vault it created itself."""

    client: TestClient
    settings: Settings
    device_id: str

    async def keyring(self) -> VaultKeyring:
        raw = await wiring.key_store(self.settings).get(VAULT_KEYRING)
        assert raw is not None
        return wiring.vault_crypto().keyring_from_bytes(raw)


def _setup(tmp_path: Path) -> tuple[Host, PairingDevice, str]:
    """The host app creates the vault; the laptop is another signed-in device of the account, known to the host."""
    cloud = tmp_path / "cloud"
    data_dir = tmp_path / "app"
    (data_dir / "db").mkdir(parents=True)
    migrated_session_factory(data_dir / "db")
    settings = Settings(data_dir=str(data_dir), storage_backend="fake", fake_telegram_dir=str(cloud))  # type: ignore[arg-type]
    client = TestClient(create_app(settings))
    assert client.post("/api/account/login/phone", json={"phone": "+57 300 000 0001"}).json()["step"] == "code_required"
    assert client.post("/api/account/login/code", json={"code": FAKE_LOGIN_CODE}).json()["step"] == "authorized"
    created = client.post("/api/vault")
    assert created.status_code == 200, created.text
    recovery_code = created.json()["recovery_code"]
    identity = asyncio.run(wiring.key_store(settings).get(DEVICE_IDENTITY))
    assert identity is not None
    host = Host(client, settings, wiring.vault_crypto().device_identity_from_bytes(identity).device_id)

    laptop = make_pairing_device(tmp_path, cloud, "laptop")
    asyncio.run(laptop.sign_in())
    _save_device(
        data_dir,
        Device(
            id=laptop.device_id,
            name="laptop · Linux",
            platform=DevicePlatform.LINUX,
            public_key=b64url_encode(laptop.identity.public_key),
            added_at=datetime(2026, 10, 1, tzinfo=UTC),
        ),
    )
    return host, laptop, recovery_code


def _save_device(data_dir: Path, device: Device) -> None:
    """A device row that reached the host through sync, written to the app's database."""
    repository = SQLiteDeviceRepository(create_session_factory(sqlite_url(data_dir / "db" / "bento.sqlite3")))
    asyncio.run(repository.save(device))


def test_list_and_rename_devices(tmp_path: Path) -> None:
    host, laptop, old_code = _setup(tmp_path)
    with host.client as client:
        listed = client.get("/api/devices")
        assert listed.status_code == 200
        items = listed.json()["items"]
        assert [item["id"] for item in items] == [laptop.device_id, host.device_id]
        for item in items:
            assert set(item) == {
                "id",
                "name",
                "platform",
                "added_at",
                "last_seen_at",
                "current",
                "removed_at",
                "introduced_by",
                "first_seen_at",
                "needs_review",
            }
            assert item["needs_review"] is False and item["introduced_by"] is None
        current = [item for item in items if item["current"]]
        assert [item["id"] for item in current] == [host.device_id] and current[0]["last_seen_at"]
        assert items[0]["removed_at"] is None and items[0]["platform"] == "linux"

        renamed = client.patch(f"/api/devices/{laptop.device_id}", json={"name": "  Portátil  de Ana "})
        assert renamed.status_code == 200 and renamed.json()["name"] == "Portátil de Ana"
        for name in ("   ", "\u0007bell", "x" * 65):
            invalid = client.patch(f"/api/devices/{laptop.device_id}", json={"name": name})
            assert invalid.status_code == 400 and invalid.json()["error"]["code"] == "validation_failed"
        assert client.patch(f"/api/devices/{laptop.device_id}", json={}).status_code == 422
        missing = client.patch("/api/devices/dev_missing", json={"name": "x"})
        assert missing.status_code == 404 and missing.json()["error"]["code"] == "device_not_found"
        text = listed.text + renamed.text
        assert old_code not in text and "public_key" not in text


def test_remove_device_returns_a_new_recovery_kit_once(tmp_path: Path) -> None:
    host, laptop, old_code = _setup(tmp_path)
    with host.client as client:
        current = client.delete(f"/api/devices/{host.device_id}")
        assert current.status_code == 409 and current.json()["error"]["code"] == "device_is_current"
        missing = client.delete("/api/devices/dev_missing")
        assert missing.status_code == 404

        removed = client.delete(f"/api/devices/{laptop.device_id}")
        assert removed.status_code == 200, removed.text
        body = removed.json()
        assert set(body) == {"device", "telegram_session_closed", "recovery_code", "recovery_qr", "removed_device_ids"}
        assert body["removed_device_ids"] == [laptop.device_id]
        assert body["device"]["id"] == laptop.device_id and body["device"]["removed_at"]
        assert body["telegram_session_closed"] is True
        assert RECOVERY_CODE.match(body["recovery_code"]) and body["recovery_code"] != old_code
        assert body["recovery_qr"] == recovery_qr_matrix(body["recovery_code"]).model_dump()

        active = client.get("/api/devices").json()["items"]
        assert [item["id"] for item in active] == [host.device_id]
        everything = client.get("/api/devices", params={"include_removed": "true"}).json()["items"]
        assert {item["id"] for item in everything} == {host.device_id, laptop.device_id}
        assert body["recovery_code"] not in client.get("/api/devices").text
        renamed_removed = client.patch(f"/api/devices/{laptop.device_id}", json={"name": "x"})
        assert renamed_removed.status_code == 409 and renamed_removed.json()["error"]["code"] == "device_removed"

    assert not asyncio.run(laptop.runtime.account.status()).authorized
    keyring = asyncio.run(host.keyring())
    assert keyring.current_epoch == 2
    assert telegram_device_model(laptop.device_id).startswith("Bento (")


def test_removal_preview_exclusions_and_acknowledging_new_devices(tmp_path: Path) -> None:
    host, laptop, _ = _setup(tmp_path)
    stranger = make_pairing_device(tmp_path, tmp_path / "cloud", "stranger")
    # A row that reached the host through another device's sync data.
    _save_device(
        tmp_path / "app",
        Device(
            id=stranger.device_id,
            name="Tablet",
            platform=DevicePlatform.LINUX,
            public_key=b64url_encode(stranger.identity.public_key),
            added_at=datetime(2026, 10, 2, tzinfo=UTC),
            introduced_by=laptop.device_id,
            first_seen_at=datetime(2026, 10, 2, tzinfo=UTC),
        ),
    )
    with host.client as client:
        listed = {item["id"]: item for item in client.get("/api/devices").json()["items"]}
        assert listed[stranger.device_id]["needs_review"] is True
        assert listed[stranger.device_id]["introduced_by"] == laptop.device_id
        assert listed[stranger.device_id]["first_seen_at"].startswith("2026-10-02")

        preview = client.get(f"/api/devices/{laptop.device_id}/removal-preview")
        assert preview.status_code == 200, preview.text
        recipients = [item["id"] for item in preview.json()["recipients"]]
        assert recipients[0] == host.device_id and set(recipients) == {host.device_id, stranger.device_id}
        assert (
            client.get(f"/api/devices/{host.device_id}/removal-preview").json()["error"]["code"] == "device_is_current"
        )
        assert client.get("/api/devices/dev_missing/removal-preview").status_code == 404

        invalid = client.request(
            "DELETE", f"/api/devices/{laptop.device_id}", json={"exclude_device_ids": [host.device_id]}
        )
        assert invalid.status_code == 400 and invalid.json()["error"]["code"] == "device_exclusion_invalid"
        removed = client.request(
            "DELETE", f"/api/devices/{laptop.device_id}", json={"exclude_device_ids": [stranger.device_id]}
        )
        assert removed.status_code == 200, removed.text
        assert removed.json()["removed_device_ids"] == [laptop.device_id, stranger.device_id]

        everything = {
            item["id"]: item for item in client.get("/api/devices", params={"include_removed": "true"}).json()["items"]
        }
        assert everything[stranger.device_id]["removed_at"] is not None
        assert everything[stranger.device_id]["needs_review"] is False

        acknowledged = client.post(f"/api/devices/{stranger.device_id}/acknowledge")
        assert acknowledged.status_code == 200 and acknowledged.json()["id"] == stranger.device_id
        assert client.post("/api/devices/dev_missing/acknowledge").status_code == 404
