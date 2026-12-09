"""Mixed-engine interop check: a Python device and a Rust device share one vault through the fake Telegram cloud.

    scripts/rust-interop.sh apps/engine/target/debug/bento-sidecar            # both role orders
    scripts/rust-interop.sh <bento-sidecar> --order rust-first --keep         # one order, keep data and logs

Invariant under test (docs/architecture/rust-migration.md): wire formats are bit-identical, so a Python device and a
Rust device act as devices of one vault. One `fake-telegram-serve` process (Python by default, `--fake-server rust`
for the engine's) holds the shared cloud; both devices reach it over `BENTO_FAKE_TELEGRAM_URL`. The Python device
runs the production entrypoints (`launcher migrate`, `bento.interfaces.http.main`, `bento.interfaces.worker.main`,
as `tests/e2e/harness.py` does); the Rust device runs `bento-sidecar api --migrate` with its in-process worker.
Pairing goes over the in-process relay double (`tests/integration/pairing/relay_double.py`).

Per order: the creator signs in by QR and creates the vault; the joiner (manual login: only the host's approval
signs it in) pairs by code over the relay; then independent check groups (`--checks`, default all) run, mostly in
both directions: transfer (listing, byte-identical download, Range, thumbnail), rename/trash/restore, albums,
favorites, folders with device-local pins and quick access, purge, concurrent conflicting edits, folder backup and
Inbox import, and removal of a third device with key rotation. Each library check ends with both devices showing the
same library through the HTTP API; finally both sync statuses end `idle` with no pending ops and no error.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
API_ROOT = REPO_ROOT / "apps" / "api"
sys.path.insert(0, str(API_ROOT))

from tests.e2e.harness import (  # noqa: E402
    LAUNCHER_MODULE,
    Device,
    DeviceError,
    _terminate,
    device_environ,
    relay_double,
    sigterm_as_interrupt,
    wait_until,
)
from tests.e2e.journey_support import (  # noqa: E402
    DOCUMENT_BYTES,
    assert_ranged_content,
    library_snapshot,
    named_asset,
    pair_over_relay,
    unique_bytes,
    wait_for_convergence,
    wait_for_named_asset,
    wait_for_remote_upload,
    wait_for_vault_ready,
    write_settled,
)

from bento.adapters.fake_telegram.model import DocumentUpload  # noqa: E402
from bento.adapters.fake_telegram.remote import RemoteFakeTelegramCloud  # noqa: E402
from bento.domain.vault import VaultChannelRole, parse_channel_marker  # noqa: E402

ORDERS = {"python-first": ("python", "rust"), "rust-first": ("rust", "python")}
CHECK_GROUPS = ("transfer", "rename", "albums", "favorites", "folders", "purge", "concurrent", "backup", "removal")
# `AssetResponse` fields both devices must report alike once an asset synced.
SYNCED_ASSET_FIELDS = (
    "kind",
    "mode",
    "folder_id",
    "filename",
    "mime_type",
    "size_bytes",
    "sha256",
    "favorite",
    "created_at",
    "taken_at",
    "width",
    "height",
    "duration_ms",
)


# Devices --------------------------------------------------------------------------------------------------------


@dataclass
class RustDevice(Device):
    """A device served by the Rust engine: `bento-sidecar api --migrate`, worker loops in the same process."""

    rust_bin: str = ""

    def migrate(self) -> None:  # `api --migrate` upgrades the catalog in-process
        return None

    def start_api(self) -> None:
        if self.api is not None and self.api.poll() is None:
            return
        log = (self.logs_dir / "api.log").open("ab")
        try:
            self.api = subprocess.Popen(
                [self.rust_bin, "api", "--migrate"],
                cwd=self.root,
                env={**self.environ, "RUST_LOG": os.environ.get("RUST_LOG", "info")},
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
        finally:
            log.close()
        wait_until(self._api_ready, timeout=60, interval=0.1, message=lambda: f"{self.name} API on {self.port}")

    def start_worker(self) -> None:  # in-process
        return None

    def stop_worker(self) -> None:
        return None


@dataclass
class FakeServer:
    process: subprocess.Popen[bytes]
    url: str


@contextlib.contextmanager
def fake_telegram_server(kind: str, cloud_dir: Path, log_path: Path, rust_bin: str) -> Iterator[FakeServer]:
    """`fake-telegram-serve` on an OS-assigned loopback port; the port comes from its ready line."""
    cloud_dir.mkdir(parents=True, exist_ok=True)
    if kind == "rust":
        command = [rust_bin, "fake-telegram-serve", "--dir", str(cloud_dir), "--port", "0"]
    else:
        command = [sys.executable, "-m", LAUNCHER_MODULE, "fake-telegram-serve", "--dir", str(cloud_dir), "--port", "0"]
    environ = device_environ(ENVIRONMENT="local", PYTHONPATH=str(API_ROOT / "src"))
    with log_path.open("ab") as stderr:
        process = subprocess.Popen(
            command, env=environ, stdout=subprocess.PIPE, stderr=stderr, start_new_session=True, cwd=cloud_dir.parent
        )
    try:
        assert process.stdout is not None
        line = process.stdout.readline().decode(errors="replace").strip()
        prefix = "BENTO_FAKE_TELEGRAM_READY "
        if not line.startswith(prefix):
            raise DeviceError(f"fake-telegram-serve ({kind}) did not start: {line!r}\n{_tail(log_path)}")
        port = int(json.loads(line[len(prefix) :])["port"])
        yield FakeServer(process, f"http://127.0.0.1:{port}")
    finally:
        _terminate(process)


def _tail(path: Path, lines: int = 60) -> str:
    if not path.is_file():
        return ""
    return "\n".join(path.read_text(encoding="utf-8", errors="replace").splitlines()[-lines:])


# Content ----------------------------------------------------------------------------------------------------------


def photo_bytes(label: str) -> bytes:
    """A real 640x480 JPEG (thumbnails must come out of it), distinct per label."""
    from PIL import Image

    seed = sum(label.encode())
    image = Image.new("RGB", (640, 480))
    pixels = image.load()
    assert pixels is not None
    for x in range(640):
        for y in range(0, 480, 4):
            color = ((x + seed) % 256, (y * 2 + seed) % 256, (x + y) % 256)
            for dy in range(4):
                pixels[x, y + dy] = color
    out = io.BytesIO()
    image.save(out, format="JPEG", quality=85)
    return out.getvalue()


# Checks -----------------------------------------------------------------------------------------------------------


@dataclass
class Run:
    order: str
    devices: dict[str, Device]
    steps: list[tuple[str, str, str]] = field(default_factory=list)  # (step, "ok"|"FAIL", detail)
    planned: int = 4  # start x2, vault, pairing; checks add theirs

    def step(self, name: str, action: Callable[[], Any]) -> Any:
        started = time.monotonic()
        try:
            result = action()
        except Exception as error:
            detail = f"{type(error).__name__}: {error}"
            self.steps.append((name, "FAIL", detail))
            print(f"[{self.order}] FAIL {name}: {detail[:2000]}", flush=True)
            if os.environ.get("BENTO_INTEROP_TRACE") == "1":
                traceback.print_exc()
            raise
        elapsed = time.monotonic() - started
        self.steps.append((name, "ok", f"{elapsed:.1f}s"))
        print(f"[{self.order}] ok   {name} ({elapsed:.1f}s)", flush=True)
        return result


def asset_ids(device: Device) -> dict[str, str]:
    """id → filename of every asset the drive root and the photo timeline show."""
    found = {item["asset"]["id"]: item["asset"]["filename"] for item in device.drive_items() if item["type"] == "asset"}
    for group in device.get("/photos/timeline")["groups"]:
        for asset in group["assets"]:
            found[asset["id"]] = asset["filename"]
    return found


def trash_ids(device: Device) -> set[str]:
    return {item["id"] for item in device.get("/trash")["items"]}


def thumbnail(device: Device, asset_id: str) -> bytes | None:
    response = device.http.get(f"/assets/{asset_id}/thumbnail")
    if response.status_code != 200:
        return None
    if not response.headers.get("content-type", "").startswith("image/"):
        raise DeviceError(f"{device.name} thumbnail of {asset_id}: content-type {response.headers.get('content-type')}")
    return response.content or None


def transfer(source: Device, target: Device, label: str) -> None:
    """Upload a document and a photo on `source`; `target` lists them, downloads them byte-identical, shows thumbs."""
    document = unique_bytes(f"{label}-document", 300_000) + DOCUMENT_BYTES
    photo = photo_bytes(label)
    doc = source.upload(f"{label}-factura.txt", document, "text/plain")
    pic = source.upload(f"{label}-playa.jpg", photo, "image/jpeg", mode="photos")
    wait_for_remote_upload(source, doc["id"], timeout=60)
    wait_for_remote_upload(source, pic["id"], timeout=60)
    source_thumb = wait_until(
        lambda: thumbnail(source, pic["id"]), timeout=60, message=f"photo thumbnail on {source.name}"
    )
    target.sync_now()
    wait_until(
        lambda: {doc["id"], pic["id"]} <= set(asset_ids(target)),
        timeout=60,
        interval=0.5,
        message=f"{source.name}'s uploads listed on {target.name}",
    )
    seen = asset_ids(target)
    assert seen[doc["id"]] == doc["filename"] and seen[pic["id"]] == pic["filename"], seen
    for asset_id in (doc["id"], pic["id"]):
        here, there = source.get(f"/assets/{asset_id}"), target.get(f"/assets/{asset_id}")
        for key in SYNCED_ASSET_FIELDS:
            assert here.get(key) == there.get(key), f"{asset_id} {key}: {here.get(key)!r} != {there.get(key)!r}"
    got = target.request("GET", f"/assets/{doc['id']}/download").content
    assert got == document, f"document differs on {target.name}: {len(got)} vs {len(document)} bytes"
    got = target.request("GET", f"/assets/{pic['id']}/download").content
    assert got == photo, f"photo differs on {target.name}: {len(got)} vs {len(photo)} bytes"
    assert_ranged_content(target, doc["id"], document, start=100_000, end=164_999)
    target_thumb = wait_until(
        lambda: thumbnail(target, pic["id"]), timeout=60, message=f"photo thumbnail on {target.name}"
    )
    assert target_thumb == source_thumb, (
        f"thumbnail differs: {source.name} {len(source_thumb)} bytes, {target.name} {len(target_thumb)} bytes"
    )


def rename_trash_restore(first: Device, second: Device, label: str) -> None:
    """Rename on `first` → seen on `second`; trash on `second` → seen on `first`; restore on `first` → both."""
    content = unique_bytes(f"{label}-roundtrip", 20_000)
    created = first.upload(f"{label}-viaje.txt", content, "text/plain")
    asset_id = created["id"]
    wait_for_remote_upload(first, asset_id, timeout=60)
    wait_until(lambda: asset_id in asset_ids(second), timeout=60, message=f"{label} upload on {second.name}")

    first.patch(f"/drive/items/{asset_id}", {"name": f"{label}-renombrado.txt"})
    wait_until(
        lambda: asset_ids(second).get(asset_id) == f"{label}-renombrado.txt",
        timeout=60,
        interval=0.5,
        message=f"rename on {second.name}",
    )

    second.delete(f"/assets/{asset_id}")
    wait_until(
        lambda: asset_id in trash_ids(first) and asset_id not in asset_ids(first),
        timeout=60,
        interval=0.5,
        message=f"trash on {first.name}",
    )

    restored = first.post("/trash/restore", {"ids": [asset_id]})
    assert restored["restored"] == 1, restored
    for device in (first, second):
        wait_until(
            lambda device=device: (
                asset_ids(device).get(asset_id) == f"{label}-renombrado.txt" and asset_id not in trash_ids(device)
            ),
            timeout=60,
            interval=0.5,
            message=f"restore on {device.name}",
        )
    for device in (first, second):
        got = device.request("GET", f"/assets/{asset_id}/download").content
        assert got == content, f"restored file differs on {device.name}"


# Library checks: each one ends with both devices showing the same `library_snapshot` -----------------------------

CONVERGE_TIMEOUT = 60.0


def converge(first: Device, second: Device, condition: Callable[[dict[str, Any]], bool] | None = None) -> dict:
    return wait_for_convergence(first, second, condition, timeout=CONVERGE_TIMEOUT)


def upload_synced(source: Device, target: Device, filename: str, content: bytes, mime: str, **options: Any) -> str:
    """Upload on `source`, wait for its remote upload, and for `target` to know the asset."""
    created = source.upload(filename, content, mime, **options)
    wait_for_remote_upload(source, created["id"], timeout=60)
    target.sync_now()
    wait_until(
        lambda: target.asset(created["id"]) is not None,
        timeout=60,
        interval=0.5,
        message=f"{filename} on {target.name}",
    )
    return str(created["id"])


def same_status(first: Device, second: Device, path: str) -> int:
    """Both devices answer `GET path` with the same status code (e.g. 404 for a deleted entity)."""
    here, there = first.http.get(path).status_code, second.http.get(path).status_code
    assert here == there, f"GET {path}: {first.name} {here}, {second.name} {there}"
    return here


def albums(first: Device, second: Device, label: str) -> None:
    """Create and add on `first`, rename and add on `second`, remove on `first`, delete on `second`."""
    one = upload_synced(first, second, f"{label}-uno.jpg", photo_bytes(f"{label}-uno"), "image/jpeg", mode="photos")
    two = upload_synced(second, first, f"{label}-dos.jpg", photo_bytes(f"{label}-dos"), "image/jpeg", mode="photos")
    album_id = first.post("/photos/albums", {"title": f"{label} Vacaciones"})["id"]
    first.post(f"/photos/albums/{album_id}/items", {"asset_id": one})
    converge(first, second, lambda shot: shot["albums"].get(album_id) == (f"{label} Vacaciones", (one,)))

    second.patch(f"/photos/albums/{album_id}", {"title": f"{label} Playa"})
    second.post(f"/photos/albums/{album_id}/items", {"asset_id": two})
    both = tuple(sorted((one, two)))
    converge(first, second, lambda shot: shot["albums"].get(album_id) == (f"{label} Playa", both))
    for device in (first, second):
        detail = device.get(f"/photos/albums/{album_id}")
        assert (detail["title"], tuple(sorted(detail["asset_ids"]))) == (f"{label} Playa", both), (device.name, detail)

    first.delete(f"/photos/albums/{album_id}/items/{one}")
    converge(first, second, lambda shot: shot["albums"].get(album_id) == (f"{label} Playa", (two,)))

    second.delete(f"/photos/albums/{album_id}")
    shot = converge(first, second, lambda shot: album_id not in shot["albums"])
    assert {one, two} <= set(shot["assets"]), "deleting an album keeps its photos"
    same_status(first, second, f"/photos/albums/{album_id}")


def favorites(first: Device, second: Device, label: str) -> None:
    """Favorite a photo on `first` and a document on `second`; unfavorite each on the other device."""
    pic = upload_synced(first, second, f"{label}-fav.jpg", photo_bytes(f"{label}-fav"), "image/jpeg", mode="photos")
    doc = upload_synced(second, first, f"{label}-fav.txt", unique_bytes(f"{label}-fav"), "text/plain")
    assert first.post(f"/photos/{pic}/favorite", {"favorite": True})["favorite"] is True
    assert second.post(f"/photos/{doc}/favorite", {"favorite": True})["favorite"] is True
    converge(first, second, lambda shot: shot["assets"][pic][2] and shot["assets"][doc][2])

    def favorite_views(device: Device) -> tuple[set[str], set[str]]:
        timeline = device.get("/photos/timeline", params={"filter": "favorites"})["groups"]
        photos = {asset["id"] for group in timeline for asset in group["assets"]}
        starred = {asset["id"] for asset in device.get("/drive/quick-access")["starred"]}
        return photos, starred

    views = {device.name: favorite_views(device) for device in (first, second)}
    assert views[first.name] == views[second.name], views
    photos, starred = views[first.name]
    assert pic in photos and doc in starred, views

    second.post(f"/photos/{pic}/favorite", {"favorite": False})
    first.post(f"/photos/{doc}/favorite", {"favorite": False})
    converge(first, second, lambda shot: not shot["assets"][pic][2] and not shot["assets"][doc][2])


def quick_access_pins(device: Device) -> dict[str, tuple[str, int]]:
    return {
        entry["folder"]["id"]: (entry["folder"]["name"], entry["item_count"])
        for entry in device.get("/drive/quick-access")["pinned"]
    }


def folders(first: Device, second: Device, label: str) -> None:
    """Create, nest, move assets, rename, pin/unpin (device-local quick access), delete, and purge a folder."""
    parent = first.post("/drive/folders", {"name": f"{label} Facturas"})["id"]
    converge(first, second, lambda shot: shot["folders"].get(parent) == f"{label} Facturas")
    child = second.post("/drive/folders", {"name": f"{label} 2026", "parent_id": parent})["id"]
    inside = upload_synced(
        second, first, f"{label}-luz.txt", unique_bytes(f"{label}-luz"), "text/plain", folder_id=parent
    )
    loose = upload_synced(first, second, f"{label}-agua.txt", unique_bytes(f"{label}-agua"), "text/plain")
    first.post(f"/drive/items/{loose}/move", {"folder_id": child})
    second.post(f"/drive/items/{inside}/move", {"folder_id": child})
    shot = converge(
        first,
        second,
        lambda shot: (
            shot["folders"].get(child) == f"{label} 2026"
            and shot["assets"][loose][1] == child
            and shot["assets"][inside][1] == child
        ),
    )
    for device in (first, second):
        assert set(device.drive_folders(parent)) == {child}, device.name
        assert set(device.drive_assets(child)) == {loose, inside}, device.name

    second.patch(f"/drive/folders/{parent}", {"name": f"{label} Hogar"})
    converge(first, second, lambda shot: shot["folders"].get(parent) == f"{label} Hogar")

    # Pins are device-local (`pin_position` is not a synced field): pinning on one device never reaches the other.
    first.request("PUT", f"/drive/folders/{parent}/pin")
    first.request("PUT", f"/drive/folders/{child}/pin")
    second.request("PUT", f"/drive/folders/{child}/pin")
    assert set(quick_access_pins(first)) == {parent, child}, quick_access_pins(first)
    second.request("DELETE", f"/drive/folders/{child}/pin")
    first.request("DELETE", f"/drive/folders/{child}/pin")
    first.request("PUT", f"/drive/folders/{child}/pin")
    for device in (first, second):
        device.sync_now()
    wait_until(lambda: sync_healthy(first) and sync_healthy(second), timeout=60, message="sync idle after pins")
    pins = quick_access_pins(first)
    assert list(pins) == [parent, child], f"{first.name} pins in order: {pins}"
    assert pins[parent] == (f"{label} Hogar", 1) and pins[child] == (f"{label} 2026", 2), pins
    assert quick_access_pins(second) == {}, f"{second.name} got {first.name}'s pins: {quick_access_pins(second)}"

    second.patch(f"/drive/folders/{child}", {"name": f"{label} Recibos"})
    converge(first, second, lambda shot: shot["folders"].get(child) == f"{label} Recibos")
    wait_until(
        lambda: quick_access_pins(first).get(child, ("", 0))[0] == f"{label} Recibos",
        timeout=30,
        message=f"renamed pinned folder in {first.name}'s quick access",
    )

    second.delete(f"/drive/folders/{parent}")
    shot = converge(first, second, lambda shot: parent in shot["trash"])
    assert parent not in shot["folders"] and child not in shot["folders"], shot["folders"]
    assert loose not in shot["assets"] and inside not in shot["assets"], "a deleted folder hides its contents"
    # The pin of a deleted folder drops out; its live subfolder keeps its own pin (only the deleted row is hidden).
    wait_until(
        lambda: set(quick_access_pins(first)) == {child}, timeout=30, message="deleted folder leaves quick access"
    )

    restored = first.post("/trash/restore", {"ids": [parent]})
    assert restored["restored"] == 1, restored
    converge(
        first,
        second,
        lambda shot: (
            parent not in shot["trash"]
            and shot["folders"].get(child) == f"{label} Recibos"
            and shot["assets"].get(loose, ("", None, False))[1] == child
        ),
    )

    second.delete(f"/drive/folders/{parent}")
    converge(first, second, lambda shot: parent in shot["trash"])
    purged = first.post("/trash/purge", {"ids": [parent]})
    assert purged["purged"] >= 1, purged
    shot = converge(first, second, lambda shot: parent not in shot["trash"])
    assert not {parent, child} & set(shot["folders"]), shot["folders"]
    for device in (first, second):
        for asset_id in (loose, inside):
            wait_until(
                lambda device=device, asset_id=asset_id: device.asset(asset_id) is None,
                timeout=60,
                message=f"purged folder content {asset_id} gone on {device.name}",
            )


def files_channel_messages(fake: RemoteFakeTelegramCloud) -> set[int]:
    chat_id = vault_channel_ids(fake)[VaultChannelRole.FILES]
    _, messages = fake.read_chat(chat_id)
    return {message.id for message in messages if message.media is not None}


def vault_channel_ids(fake: RemoteFakeTelegramCloud) -> dict[VaultChannelRole, int]:
    channels: dict[VaultChannelRole, int] = {}
    for chat in fake.dialogs():
        marker = parse_channel_marker(chat.about)
        if marker is not None:
            channels[marker[0]] = int(chat.id)
    return channels


def vault_header(fake: RemoteFakeTelegramCloud) -> dict[str, Any]:
    sync_id = vault_channel_ids(fake)[VaultChannelRole.SYNC]
    chat = fake.chat(sync_id)
    assert chat.pinned_message_id is not None
    pinned = fake.message(sync_id, chat.pinned_message_id)
    assert pinned is not None and pinned.text
    return dict(json.loads(pinned.text))


def purge(first: Device, second: Device, fake: RemoteFakeTelegramCloud, label: str) -> None:
    """Trash on `second`, purge on `first`: both drop the asset, and its parts leave the Files channel."""
    before = files_channel_messages(fake)
    doomed = upload_synced(second, first, f"{label}-borrar.txt", unique_bytes(f"{label}-borrar", 200_000), "text/plain")
    parts = files_channel_messages(fake) - before
    assert parts, "the upload added parts to the Files channel"
    second.delete(f"/assets/{doomed}")
    converge(first, second, lambda shot: doomed in shot["trash"])
    purged = first.post("/trash/purge", {"ids": [doomed]})
    assert purged["purged"] == 1, purged
    wait_until(
        lambda: not (parts & files_channel_messages(fake)), timeout=60, message="purged parts left the Files channel"
    )
    shot = converge(first, second, lambda shot: doomed not in shot["trash"])
    assert doomed not in shot["assets"]
    for device in (first, second):
        wait_until(
            lambda device=device: device.asset(doomed) is None, timeout=60, message=f"purged asset on {device.name}"
        )
        same_status(first, second, f"/assets/{doomed}/download")


def concurrent_edits(first: Device, second: Device, label: str) -> None:
    """Interleaved edits of the same entities on both devices, no waiting in between: one final state."""
    doc = upload_synced(first, second, f"{label}-doc.txt", unique_bytes(f"{label}-doc"), "text/plain")
    pic = upload_synced(second, first, f"{label}-pic.jpg", photo_bytes(f"{label}-pic"), "image/jpeg", mode="photos")
    folder = first.post("/drive/folders", {"name": f"{label} Carpeta"})["id"]
    converge(first, second, lambda shot: folder in shot["folders"])

    first.patch(f"/drive/items/{doc}", {"name": f"{label}-uno.txt"})
    second.patch(f"/drive/items/{doc}", {"name": f"{label}-dos.txt"})
    first.post(f"/drive/items/{doc}/move", {"folder_id": folder})
    second.post(f"/photos/{pic}/favorite", {"favorite": True})
    first.post(f"/photos/{pic}/favorite", {"favorite": False})
    first.patch(f"/drive/folders/{folder}", {"name": f"{label} Norte"})
    second.patch(f"/drive/folders/{folder}", {"name": f"{label} Sur"})
    album = second.post("/photos/albums", {"title": f"{label} Album"})["id"]
    second.post(f"/photos/albums/{album}/items", {"asset_id": pic})
    first.patch(f"/drive/items/{pic}", {"name": f"{label}-foto.jpg"})
    for device in (first, second):
        device.sync_now()

    shot = converge(first, second, lambda shot: album in shot["albums"] and shot["assets"][doc][1] == folder)
    assert shot["assets"][doc][0] in {f"{label}-uno.txt", f"{label}-dos.txt"}, shot["assets"][doc]
    assert shot["folders"][folder] in {f"{label} Norte", f"{label} Sur"}, shot["folders"][folder]
    assert shot["assets"][pic][0] == f"{label}-foto.jpg", shot["assets"][pic]
    assert shot["albums"][album] == (f"{label} Album", (pic,)), shot["albums"][album]

    # Same entity, conflicting delete and edit: trash on one device while the other renames it.
    second.delete(f"/assets/{doc}")
    first.patch(f"/drive/items/{doc}", {"name": f"{label}-tres.txt"})
    for device in (first, second):
        device.sync_now()
    wait_until(lambda: sync_healthy(first) and sync_healthy(second), timeout=60, message="sync idle after conflicts")
    converge(first, second)
    if same_status(first, second, f"/assets/{doc}") != 200:  # a trashed asset is not found on both
        return
    here, there = first.get(f"/assets/{doc}"), second.get(f"/assets/{doc}")
    for key in (*SYNCED_ASSET_FIELDS, "deleted_at"):
        assert here.get(key) == there.get(key), f"{doc} {key}: {here.get(key)!r} != {there.get(key)!r}"


def backup_and_inbox(first: Device, second: Device, fake: RemoteFakeTelegramCloud, root: Path, label: str) -> None:
    """A folder backup source on `first` reaches `second`; an Inbox document is imported exactly once."""
    source_dir = root / f"{label}-pictures"
    source_dir.mkdir(parents=True, exist_ok=True)
    content = unique_bytes(f"{label}-respaldo", 50_000)
    write_settled(source_dir / f"{label}-respaldo.txt", content)
    source = first.post("/backup/sources", {"path": str(source_dir), "label": f"{label} Fotos"})
    assert source["enabled"], source
    backed_up = wait_for_named_asset(first, f"{label}-respaldo.txt", timeout=60)
    wait_for_remote_upload(first, backed_up, timeout=60)
    second.sync_now()
    assert wait_for_named_asset(second, f"{label}-respaldo.txt", timeout=60) == backed_up
    assert second.request("GET", f"/assets/{backed_up}/download").content == content
    first.request("DELETE", f"/backup/sources/{source['id']}")

    inbox = vault_channel_ids(fake)[VaultChannelRole.INBOX]
    note = unique_bytes(f"{label}-bandeja", 30_000)
    name = f"{label}-bandeja.txt"
    fake.post_message(inbox, document=DocumentUpload(note, name, "text/plain"))
    for device in (first, second):
        imported = wait_for_named_asset(device, name, timeout=90)
        assert device.request("GET", f"/assets/{imported}/download").content == note
    time.sleep(5)  # a second import (both devices racing for one Inbox message) would show up by now
    converge(first, second)
    for device in (first, second):
        copies = [aid for aid, (filename, _, _) in library_snapshot(device)["assets"].items() if filename == name]
        assert len(copies) == 1, f"{device.name} imported the Inbox document {len(copies)} times"


def remove_device(remover: Device, other: Device, removed: Device, fake: RemoteFakeTelegramCloud, label: str) -> None:
    """`removed` (paired by `remover`) uploads, then `remover` removes it: keys rotate, both remaining devices read
    the file sealed before the rotation and the files each one uploads after it; `removed` is signed out."""
    old = unique_bytes(f"{label}-antes", 120_000)
    old_id = upload_synced(removed, remover, f"{label}-antes.txt", old, "text/plain")
    other.sync_now()
    wait_until(lambda: other.asset(old_id) is not None, timeout=60, message=f"pre-rotation file on {other.name}")
    epoch_before = vault_header(fake)["current_epoch"]
    removed_id = next(item["id"] for item in removed.get("/devices")["items"] if item["current"])

    removal = remover.delete(f"/devices/{removed_id}")
    assert removal["device"]["id"] == removed_id and removal["device"]["removed_at"], removal
    assert removal["recovery_code"], "removal hands out a new recovery kit"
    wait_until(lambda: vault_header(fake)["current_epoch"] > epoch_before, timeout=30, message="key rotation")

    def live(device: Device) -> set[str]:
        return {item["id"] for item in device.get("/devices")["items"] if item["removed_at"] is None}

    wait_until(
        lambda: len(live(remover)) == 2 and live(other) == live(remover) and removed_id not in live(other),
        timeout=60,
        message="both remaining devices drop the removed one",
    )
    wait_until(lambda: removed.get("/account")["step"] == "signed_out", timeout=60, message=f"{removed.name} out")

    new_ids: dict[str, tuple[str, bytes]] = {}
    for source, target in ((remover, other), (other, remover)):
        content = unique_bytes(f"{label}-despues-{source.name}", 120_000)
        new_ids[source.name] = (
            upload_synced(source, target, f"{label}-despues-{source.name}.txt", content, "text/plain"),
            content,
        )
    for device in (remover, other):
        assert device.request("GET", f"/assets/{old_id}/download").content == old, f"old file on {device.name}"
        for asset_id, content in new_ids.values():
            got = device.request("GET", f"/assets/{asset_id}/download").content
            assert got == content, f"post-rotation file {asset_id} on {device.name}"
    converge(remover, other)
    for asset_id, _ in new_ids.values():
        assert removed.asset(asset_id) is None, f"{removed.name} received a post-removal file"
    assert named_asset(removed, f"{label}-despues-{remover.name}.txt") is None


def sync_healthy(device: Device) -> dict[str, Any] | None:
    status = device.get("/sync/status")
    if status["state"] == "idle" and status["pending_ops"] == 0 and status["error"] is None:
        return status
    return None


# Orders -----------------------------------------------------------------------------------------------------------


def run_order(order: str, root: Path, rust_bin: str, relay_url: str, fake_kind: str, selected: set[str]) -> Run:
    root.mkdir(parents=True, exist_ok=True)
    creator_kind, joiner_kind = ORDERS[order]
    with fake_telegram_server(fake_kind, root / "fake-telegram", root / "fake-telegram.log", rust_bin) as server:

        def make(kind: str, *, manual_login: bool, name: str = "") -> Device:
            options: dict[str, Any] = {
                "name": name or kind,
                "root": root / (name or kind),
                "cloud_dir": root / "fake-telegram",
                "relay_url": relay_url,
                "manual_login": manual_login,
                "extra_env": {"BENTO_FAKE_TELEGRAM_URL": server.url},
            }
            if kind == "rust":
                return RustDevice(rust_bin=rust_bin, **options)
            return Device(**options)

        creator = make(creator_kind, manual_login=False)
        joiner = make(joiner_kind, manual_login=True)
        run = Run(order, {creator_kind: creator, joiner_kind: joiner})
        try:
            run.step(f"start {creator.name} (creator)", creator.start)
            run.step(f"start {joiner.name} (joiner)", joiner.start)

            def create_vault() -> None:
                assert creator.get("/vault")["state"] == "signed_out"
                creator.sign_in_with_qr()
                assert creator.get("/vault")["state"] == "no_vault"
                created = creator.post("/vault")
                # `bootstrapping` is legitimate for a moment: a device without a cursor bootstraps (an empty log for
                # the creator), and the Rust in-process worker can start that before the response is built.
                assert created["vault"]["state"] in {"ready", "bootstrapping"}, created
                wait_for_vault_ready(creator, timeout=30)
                run.vault_id = created["vault"]["vault_id"]  # type: ignore[attr-defined]

            run.step(f"{creator.name} signs in and creates the vault", create_vault)

            def pair() -> None:
                assert joiner.get("/account")["step"] == "signed_out"
                pair_over_relay(creator, joiner)
                assert joiner.get("/account")["step"] == "authorized"
                status = wait_for_vault_ready(joiner, timeout=60)
                assert status["vault_id"] == run.vault_id, status  # type: ignore[attr-defined]
                devices = wait_until(
                    lambda: (
                        (items := joiner.get("/devices")["items"])
                        and len([item for item in items if item["removed_at"] is None]) == 2
                        and items
                    ),
                    timeout=60,
                    message="two devices on the joiner",
                )
                assert len(devices) == 2
                assert len([item for item in creator.get("/devices")["items"] if item["removed_at"] is None]) == 2

            run.step(f"{joiner.name} pairs over the relay", pair)

            python, rust = run.devices["python"], run.devices["rust"]
            fake = RemoteFakeTelegramCloud(server.url, root / "driver-cache")
            third: list[Device] = []

            def removal() -> None:
                # The removed device runs the joiner's engine; the creator (the other engine) pairs and removes it.
                extra = make(joiner_kind, manual_login=True, name=f"{joiner_kind}-3")
                third.append(extra)
                extra.start()
                pair_over_relay(creator, extra)
                wait_for_vault_ready(extra, timeout=60)
                remove_device(creator, joiner, extra, fake, "rm")

            checks: list[tuple[str, str, Callable[[], Any]]] = [
                ("transfer", "python uploads, rust sees", lambda: transfer(python, rust, f"{order}-py")),
                ("transfer", "rust uploads, python sees", lambda: transfer(rust, python, f"{order}-rs")),
                (
                    "rename",
                    "rename/trash/restore (python→rust→python)",
                    lambda: rename_trash_restore(python, rust, "rt-py"),
                ),
                (
                    "rename",
                    "rename/trash/restore (rust→python→rust)",
                    lambda: rename_trash_restore(rust, python, "rt-rs"),
                ),
                ("albums", "albums (python creates, rust edits)", lambda: albums(python, rust, "al-py")),
                ("albums", "albums (rust creates, python edits)", lambda: albums(rust, python, "al-rs")),
                ("favorites", "favorites (python→rust)", lambda: favorites(python, rust, "fv-py")),
                ("favorites", "favorites (rust→python)", lambda: favorites(rust, python, "fv-rs")),
                ("folders", "folders + pins (python creates, rust edits)", lambda: folders(python, rust, "fo-py")),
                ("folders", "folders + pins (rust creates, python edits)", lambda: folders(rust, python, "fo-rs")),
                ("purge", "purge (rust trashes, python purges)", lambda: purge(python, rust, fake, "pu-py")),
                ("purge", "purge (python trashes, rust purges)", lambda: purge(rust, python, fake, "pu-rs")),
                ("concurrent", "concurrent edits converge", lambda: concurrent_edits(python, rust, "cc")),
                (
                    "backup",
                    "backup + inbox (python source)",
                    lambda: backup_and_inbox(python, rust, fake, root, "bk-py"),
                ),
                ("backup", "backup + inbox (rust source)", lambda: backup_and_inbox(rust, python, fake, root, "bk-rs")),
                ("removal", f"{creator.name} removes a {joiner_kind} device, keys rotate", removal),
            ]
            for group, name, action in checks:
                if selected and group not in selected:
                    continue
                run.planned += 1
                with contextlib.suppress(Exception):  # independent checks: a failure is reported, the rest still run
                    run.step(name, action)

            def healthy() -> None:
                for device in (python, rust):
                    device.sync_now()
                    wait_until(lambda device=device: sync_healthy(device), timeout=60, message=f"{device.name} idle")
                    assert device.get("/vault")["state"] == "ready"

            run.planned += 2
            run.step("sync healthy on both", healthy)
            run.step("restart rust: session and keys survive", lambda: _restart_check(rust))
            if any(outcome == "FAIL" for _, outcome, _ in run.steps):
                raise DeviceError("a check failed")
        except Exception:  # noqa: BLE001 - any failed step: print the logs and report it in the summary
            for device in (creator, joiner, *third):
                for role in ("api", "worker"):
                    tail = device.log_tail(role, 40)
                    if tail:
                        print(f"----- {order} {device.name} {role} -----\n{tail}", flush=True)
            fake_tail = _tail(root / "fake-telegram.log", 20)
            if fake_tail:
                print(f"----- {order} fake-telegram -----\n{fake_tail}", flush=True)
        finally:
            for device in (creator, joiner, *third):
                with contextlib.suppress(Exception):
                    device.stop()
    return run


def _restart_check(device: Device) -> None:
    before = asset_ids(device)
    device.restart()
    assert device.get("/account")["step"] == "authorized"
    wait_for_vault_ready(device, timeout=60)
    assert asset_ids(device) == before


# Main -------------------------------------------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="rust-interop", description=__doc__, formatter_class=argparse.RawTextHelpFormatter
    )
    parser.add_argument("rust_bin", help="path to the Rust bento-sidecar")
    parser.add_argument("--order", choices=(*ORDERS, "both"), default="both")
    parser.add_argument("--fake-server", choices=("python", "rust"), default="python")
    parser.add_argument("--root", help="state directory (default: a new temporary directory)")
    parser.add_argument("--keep", action="store_true", help="keep the state directory (data and logs)")
    parser.add_argument(
        "--checks",
        default="",
        help=f"comma-separated subset of check groups (default: all): {', '.join(CHECK_GROUPS)}",
    )
    arguments = parser.parse_args(argv)

    rust_bin = str(Path(arguments.rust_bin).resolve())
    if not os.access(rust_bin, os.X_OK):
        print(f"not an executable: {rust_bin}", file=sys.stderr)
        return 2
    root = Path(arguments.root).resolve() if arguments.root else Path(tempfile.mkdtemp(prefix="bento-interop-"))
    root.mkdir(parents=True, exist_ok=True)
    orders = list(ORDERS) if arguments.order == "both" else [arguments.order]
    selected = {name.strip() for name in arguments.checks.split(",") if name.strip()}
    if unknown := selected - set(CHECK_GROUPS):
        parser.error(f"unknown check groups: {', '.join(sorted(unknown))}")
    runs: list[Run] = []
    try:
        with sigterm_as_interrupt(), relay_double() as relay_url:
            runs.extend(
                run_order(order, root / order, rust_bin, relay_url, arguments.fake_server, selected) for order in orders
            )
    finally:
        if not arguments.keep and not arguments.root:
            shutil.rmtree(root, ignore_errors=True)
        else:
            print(f"state kept in {root}")

    failed = False
    print("\nSummary")
    for run in runs:
        for name, outcome, detail in run.steps:
            print(f"  {run.order:13} {outcome:4} {name} ({detail[:300]})")
        if len(run.steps) < run.planned or any(outcome != "ok" for _, outcome, _ in run.steps):
            failed = True
    print("RESULT:", "FAIL" if failed else "PASS")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
