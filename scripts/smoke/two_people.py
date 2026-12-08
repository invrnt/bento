"""Boot one local Bento instance per person against one fake Telegram cloud with several accounts.

    uv run --project apps/api python scripts/smoke/two_people.py                     # ana and carlos, signed out
    uv run --project apps/api python scripts/smoke/two_people.py --setup vaults      # each signs in, has a vault
    uv run --project apps/api python scripts/smoke/two_people.py --people 4 --web    # ana, carlos, beto, dani + UIs

Each person's instance runs the real entrypoints (`launcher migrate`, `bento.interfaces.http.main`,
`bento.interfaces.worker.main`) with its own data directory under `<root>/<person>/laptop/data`, its own API port
and `BENTO_FAKE_TELEGRAM_ACCOUNT=<person>`, so its QR signs in to that person's account. All of them share
`<root>/fake-telegram`. No relay. State is kept between runs (use `--reset` to start over). Ctrl+C stops everything.

Helpers for a cloud that is already running (same `--root`):

    two_people.py people                # accounts and the channels each one is in
    two_people.py fault flood_wait 90   # every instance gets FLOOD_WAIT for 90 s
    two_people.py fault network 30      # Telegram unreachable for 30 s
    two_people.py fault clear
"""

from __future__ import annotations

import argparse
import shutil
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
API_ROOT = REPO_ROOT / "apps" / "api"
sys.path.insert(0, str(API_ROOT))

from tests.e2e.harness import World, sigterm_as_interrupt  # noqa: E402
from two_devices import _fault, _port_free, _shown, _start_web, _stop_process, _wait_forever  # noqa: E402

from bento.adapters.fake_telegram import SEEDED_PEOPLE, FakeTelegramCloud  # noqa: E402
from bento.domain.telegram import TelegramChatKind  # noqa: E402

PEOPLE = tuple(person.short for person in SEEDED_PEOPLE)
DEVICE = "laptop"


def main(argv: list[str] | None = None) -> int:
    arguments = _parser().parse_args(argv)
    root = Path(arguments.root).expanduser().resolve()
    if arguments.command == "fault":
        return _fault(root, arguments.kind, arguments.seconds)
    if arguments.command == "people":
        return _people(root)
    return _up(root, arguments)


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="two_people.py", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--root",
        default=str(REPO_ROOT / "data" / "dev" / "smoke-people"),
        help="state directory (default: data/dev/smoke-people)",
    )
    parser.add_argument("--reset", action="store_true", help="delete the state directory first")
    parser.add_argument("--people", type=int, default=2, choices=range(1, len(PEOPLE) + 1), metavar="N")
    parser.add_argument("--api-port", type=int, default=8000, help="API port of ana; the next people count up")
    parser.add_argument("--web-port", type=int, default=5173, help="web port of ana; the next people count up")
    parser.add_argument(
        "--setup",
        choices=("none", "signed-in", "vaults"),
        default="none",
        help="signed-in: each person signs in with QR; vaults: each also creates their own vault",
    )
    parser.add_argument("--web", action="store_true", help="also run `npm --prefix apps/web run dev` per person")
    commands = parser.add_subparsers(dest="command")
    commands.add_parser("people", help="list the accounts of the running fake cloud and their channels")
    fault = commands.add_parser("fault", help="inject a Telegram fault into the running fake cloud")
    fault.add_argument("kind", choices=("flood_wait", "network", "clear"))
    fault.add_argument("seconds", nargs="?", type=float, default=60.0)
    return parser


def _up(root: Path, arguments: argparse.Namespace) -> int:
    if arguments.reset and root.exists():
        shutil.rmtree(root)
    root.mkdir(parents=True, exist_ok=True)
    ports = [(arguments.api_port + index, arguments.web_port + index) for index in range(arguments.people)]
    busy = [port for pair in ports for port in pair[: 2 if arguments.web else 1] if not _port_free(port)]
    if busy:
        ports_text = ", ".join(map(str, busy))
        print(f"Ports already in use: {ports_text} (stop the other instance or pass --api-port/--web-port)")
        return 1

    with sigterm_as_interrupt():
        world = World(root)
        web: list[subprocess.Popen[bytes]] = []
        try:
            for name, (api_port, web_port) in zip(PEOPLE, ports, strict=False):
                print(f"Starting {name} ...", flush=True)
                world.person(name).device(DEVICE, port=api_port, web_port=web_port)
            recovery = _prepare(world, arguments.setup)
            if arguments.web:
                web = [_start_web(device) for device in world.devices.values()]
            _print_summary(world, recovery, web_started=bool(web))
            _wait_forever(world)
        except KeyboardInterrupt:
            pass
        finally:
            print("\nStopping ...", flush=True)
            for process in web:
                _stop_process(process)
            world.stop()
    return 0


def _prepare(world: World, setup: str) -> dict[str, str]:
    """Sign each person in (once); with `vaults` also create their vault. Returns new recovery codes by device."""
    recovery: dict[str, str] = {}
    if setup == "none":
        return recovery
    for device in world.devices.values():
        if device.get("/account")["step"] != "authorized":
            device.sign_in_with_qr()
        if setup == "vaults" and device.get("/vault")["state"] == "no_vault":
            recovery[device.name] = device.post("/vault")["recovery_code"]
    return recovery


def _print_summary(world: World, recovery: dict[str, str], *, web_started: bool) -> None:
    print(f"\nFake Telegram cloud: {_shown(world.cloud_dir)}\nRelay: none\n")
    names = {person.short: person.name for person in SEEDED_PEOPLE}
    for device in world.devices.values():
        status = device.get("/account")
        if status["step"] == "authorized":
            account = f"{status['account']['display_name']} ({status['account']['user_id']})"
        else:
            account = f"signed out; its QR signs in to {names.get(device.account, device.account)}"
        ui = f"http://127.0.0.1:{device.web_port}"
        print(f"  {device.name}  {account}\n     API {device.base_url}  UI {ui}  logs {_shown(device.logs_dir)}")
        if not web_started:
            print(
                f"     VITE_API_BASE_URL={device.base_url} npm --prefix apps/web run dev -- "
                f"--port {device.web_port} --strictPort"
            )
        if device.name in recovery:
            print(f"     Recovery code of the new vault: {recovery[device.name]}")
    print("\nPress Ctrl+C to stop. Accounts: two_people.py people. Faults: two_people.py fault ...\n", flush=True)


def _people(root: Path) -> int:
    cloud_dir = root / "fake-telegram"
    if not (cloud_dir / "cloud.json").is_file():
        print(f"No fake cloud under {_shown(cloud_dir)} yet: start the instances first")
        return 1
    cloud = FakeTelegramCloud(cloud_dir)
    for person in cloud.people():
        print(f"{person.short:<8} {person.user_id}  {person.name}  {person.phone}")
        dialogs = cloud.dialogs(actor=person.user_id)
        channels = [chat for chat in dialogs if chat.kind == TelegramChatKind.CHANNEL]
        for chat in channels:
            requests = f", {chat.pending_join_requests} join requests" if chat.pending_join_requests else ""
            print(f"    {chat.id}  {chat.title}  ({chat.role or 'member'}{requests})")
        if not channels:
            print("    no channels")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
