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
signs it in) pairs by code over the relay; then a document and a photo go up on the Python device and are checked on
the Rust device (listing, byte-identical download, Range, thumbnail), the same in the other direction, a rename,
trash and restore round trip, and both sync statuses end `idle` with no pending ops and no error.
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
    pair_over_relay,
    unique_bytes,
    wait_for_remote_upload,
    wait_for_vault_ready,
)

ORDERS = {"python-first": ("python", "rust"), "rust-first": ("rust", "python")}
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


def sync_healthy(device: Device) -> dict[str, Any] | None:
    status = device.get("/sync/status")
    if status["state"] == "idle" and status["pending_ops"] == 0 and status["error"] is None:
        return status
    return None


# Orders -----------------------------------------------------------------------------------------------------------


def run_order(order: str, root: Path, rust_bin: str, relay_url: str, fake_kind: str) -> Run:
    root.mkdir(parents=True, exist_ok=True)
    creator_kind, joiner_kind = ORDERS[order]
    with fake_telegram_server(fake_kind, root / "fake-telegram", root / "fake-telegram.log", rust_bin) as server:

        def make(kind: str, *, manual_login: bool) -> Device:
            options: dict[str, Any] = {
                "name": kind,
                "root": root / kind,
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
            run.step("python uploads, rust sees", lambda: transfer(python, rust, f"{order}-py"))
            run.step("rust uploads, python sees", lambda: transfer(rust, python, f"{order}-rs"))
            run.step("rename/trash/restore (python→rust→python)", lambda: rename_trash_restore(python, rust, "rt-py"))
            run.step("rename/trash/restore (rust→python→rust)", lambda: rename_trash_restore(rust, python, "rt-rs"))

            def healthy() -> None:
                for device in (python, rust):
                    device.sync_now()
                    wait_until(lambda device=device: sync_healthy(device), timeout=60, message=f"{device.name} idle")
                    assert device.get("/vault")["state"] == "ready"

            run.step("sync healthy on both", healthy)
            run.step("restart rust: session and keys survive", lambda: _restart_check(rust))
        except Exception:  # noqa: BLE001 - any failed step: print the logs and report it in the summary
            for device in (creator, joiner):
                for role in ("api", "worker"):
                    tail = device.log_tail(role, 40)
                    if tail:
                        print(f"----- {order} {device.name} {role} -----\n{tail}", flush=True)
            fake_tail = _tail(root / "fake-telegram.log", 20)
            if fake_tail:
                print(f"----- {order} fake-telegram -----\n{fake_tail}", flush=True)
        finally:
            for device in (creator, joiner):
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
    arguments = parser.parse_args(argv)

    rust_bin = str(Path(arguments.rust_bin).resolve())
    if not os.access(rust_bin, os.X_OK):
        print(f"not an executable: {rust_bin}", file=sys.stderr)
        return 2
    root = Path(arguments.root).resolve() if arguments.root else Path(tempfile.mkdtemp(prefix="bento-interop-"))
    root.mkdir(parents=True, exist_ok=True)
    orders = list(ORDERS) if arguments.order == "both" else [arguments.order]
    runs: list[Run] = []
    try:
        with sigterm_as_interrupt(), relay_double() as relay_url:
            runs.extend(run_order(order, root / order, rust_bin, relay_url, arguments.fake_server) for order in orders)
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
        expected = 10
        if len(run.steps) < expected or any(outcome != "ok" for _, outcome, _ in run.steps):
            failed = True
    print("RESULT:", "FAIL" if failed else "PASS")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
