"""Differential mode: run the HTTP API tests against the Rust engine (`bento-sidecar api`) instead of FastAPI.

Opt-in with `BENTO_TEST_TARGET=rust` and `BENTO_RUST_BIN=<path to bento-sidecar>` (see docs/dev/rust-differential.md and
`scripts/rust-differential.sh`). The default (Python) mode patches nothing; it only uses `enabled()` and, for a second
concurrent app, the subprocess server (`RustApp(launcher=python_launcher_command())`, see `tests/api/real_apps.py`).

How it works, without editing the test files:
- `bento.interfaces.http.main.create_app` is replaced by `RustApp`: it turns the test's `Settings(...)` (only the fields
  the test set, plus `data_dir`) into the environment variables the engine reads and starts one real server process
  per app on an OS-assigned loopback port (`api --ephemeral`, which prints `BENTO_API_READY {"port":N}`).
- `fastapi.testclient.TestClient` is replaced by `RustTestClient`, an `httpx.Client` with the same constructor and
  defaults. It sends each request to that port but keeps the `Host` header the test's `base_url` implies, exactly as
  the in-process TestClient does, so the request guard sees the same requests.
- The harness holds `<data_dir>/worker.lock` while a server runs, so the engine's in-process worker idles: an
  in-process TestClient runs no worker either (`BENTO_RUST_WORKER=1` lets it run).
- Tests that need Python internals are skipped: the ones listed in `PYTHON_ONLY`, those marked
  `@pytest.mark.python_only`, and, at run time, any test that touches `app.state`, `app.dependency_overrides` or
  another attribute of the FastAPI app, or wraps a Python ASGI app in a TestClient.
"""

from __future__ import annotations

import contextlib
import fcntl
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Any

import httpx
import pytest

ENV_TARGET = "BENTO_TEST_TARGET"
ENV_BIN = "BENTO_RUST_BIN"
ENV_START_TIMEOUT = "BENTO_RUST_START_TIMEOUT"
ENV_WORKER = "BENTO_RUST_WORKER"
ENV_MIGRATE = "BENTO_RUST_MIGRATE"
ENV_KEEP_LOGS = "BENTO_RUST_KEEP_LOGS"

READY_PREFIX = "BENTO_API_READY "
WORKER_LOCK_FILE = "worker.lock"
REQUEST_TIMEOUT_SECONDS = 120.0
STOP_TIMEOUT_SECONDS = 15.0
_DEFAULT_DATA_DIR = "/app/data"

# Environment the Python app reads at `create_app` time instead of `Settings` (an explicit `guard_environ` or
# `desktop_environ` replaces these for the guard and the desktop gate).
_GUARD_ENV = ("BENTO_API_TOKEN", "BENTO_ALLOWED_HOSTS")
_DESKTOP_ENV = ("BENTO_DESKTOP_API_TOKEN", "BENTO_DESKTOP_ORIGIN", "BENTO_DESKTOP_CLI_TOKEN")

PYTHON_ONLY: dict[str, str] = {
    # Pure Python units: no HTTP server involved.
    "tests/api/android/test_export_openapi.py": "Python OpenAPI exporter (the Rust contract is apps/engine/contracts)",
    "tests/api/test_request_guard.py::test_host_parsing": "pure Python helpers",
    "tests/api/smart_search/test_smart_search_glue_api.py::test_physical_ram_is_read_from_the_standard_library": (
        "pure Python helper"
    ),
    # Python middleware wrapped around toy Starlette apps.
    "tests/api/test_request_guard.py::test_api_token_on_websockets": "Python guard on a toy websocket app",
    "tests/api/test_request_guard.py::test_websockets_unchanged_without_api_token": (
        "Python guard on a toy websocket app"
    ),
    "tests/api/test_desktop_security.py::test_desktop_websocket_handshake_needs_the_same_origin_and_token": (
        "Python desktop middleware on a toy websocket app"
    ),
    "tests/api/test_desktop_security.py::test_desktop_websocket_accepts_renderer_and_cli_credentials": (
        "Python desktop middleware on a toy websocket app"
    ),
    "tests/api/test_desktop_security.py::test_desktop_middleware_rejects_unknown_scope_types": (
        "Python desktop middleware called directly"
    ),
    # Python composition-root or worker internals (monkeypatched factories, the Python job dispatcher, bridges).
    "tests/api/android/test_android_http.py": "Python Android host bridges and an injected storage pipeline",
    "tests/api/smart_search/test_activation_without_restart.py": (
        "Python worker dispatcher and a monkeypatched model catalog"
    ),
    "tests/api/smart_search/test_smart_search_glue_api.py::test_default_wiring_reads_this_machine_and_the_platform": (
        "monkeypatches the Python host_resources probe"
    ),
    "tests/api/search/test_document_text_search_api.py": "Python worker dispatcher and injected search dependencies",
    "tests/api/pairing/test_pairing_api.py::test_composition_root_wires_the_stage_15_factories": (
        "monkeypatches the Python composition root and reads app.state"
    ),
}


def enabled() -> bool:
    return os.environ.get(ENV_TARGET, "").strip().lower() == "rust"


def python_only_reason(nodeid: str) -> str | None:
    for key, reason in PYTHON_ONLY.items():
        if nodeid == key or nodeid.startswith((f"{key}::", f"{key}[")):
            return reason
    return None


def _skip(what: str) -> None:
    pytest.skip(f"python_only (rust target): {what}")


# Server processes -------------------------------------------------------------------------------------------------


class _WorkerLocks:
    """One held `flock` per data directory (a second `flock` from this process on another descriptor would fail)."""

    def __init__(self) -> None:
        self._held: dict[Path, tuple[int, int]] = {}

    def acquire(self, data_dir: Path) -> None:
        key = data_dir.resolve()
        if key in self._held:
            fd, count = self._held[key]
            self._held[key] = (fd, count + 1)
            return
        key.mkdir(parents=True, exist_ok=True)
        fd = os.open(key / WORKER_LOCK_FILE, os.O_RDWR | os.O_CREAT | os.O_APPEND, 0o600)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            os.close(fd)
            raise RuntimeError(f"another process holds the worker lock of {key}") from None
        self._held[key] = (fd, 1)

    def release(self, data_dir: Path) -> None:
        key = data_dir.resolve()
        fd, count = self._held.get(key, (-1, 0))
        if count > 1:
            self._held[key] = (fd, count - 1)
            return
        if count == 1:
            del self._held[key]
            fcntl.flock(fd, fcntl.LOCK_UN)
            os.close(fd)


_LOCKS = _WorkerLocks()
_LIVE: list[RustServer] = []


def _engine_binary() -> str:
    binary = os.environ.get(ENV_BIN, "").strip()
    if not binary or not os.access(binary, os.X_OK):
        raise pytest.UsageError(f"{ENV_BIN} must point to an executable bento-sidecar (got {binary!r})")
    return binary


def python_launcher_command() -> list[str]:
    """The Python launcher (`bento.interfaces.desktop.launcher`) in a subprocess: what `--python-control` runs."""
    code = "import sys; from bento.interfaces.desktop.launcher import main; sys.exit(main(tuple(sys.argv[1:])))"
    return [sys.executable, "-c", code]


class RustServer:
    """One `<launcher> api --ephemeral` process for one `create_app` call (the engine unless `launcher` says)."""

    def __init__(self, env: Mapping[str, str], data_dir: Path, *, launcher: list[str] | None = None) -> None:
        self.launcher = list(launcher) if launcher is not None else [_engine_binary()]
        self.env = dict(env)
        self.data_dir = data_dir
        self.workdir = Path(tempfile.mkdtemp(prefix="bento-rust-run-"))
        self.log_path = self.workdir / "sidecar.log"
        self.port: int | None = None
        self._ready = threading.Event()
        self._hold_worker = os.environ.get(ENV_WORKER) != "1"
        if self._hold_worker:
            _LOCKS.acquire(data_dir)
        command = [*self.launcher, "api", "--ephemeral"]
        if os.environ.get(ENV_MIGRATE) == "1":
            command.append("--migrate")
        self._log = self.log_path.open("w", encoding="utf-8")
        # cwd is an empty directory: the engine reads `.env` from the working directory, Python Settings never do.
        self.process = subprocess.Popen(
            command,
            cwd=self.workdir,
            env=dict(env),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=self._log,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        _LIVE.append(self)
        self._reader = threading.Thread(target=self._read_stdout, name="bento-sidecar-stdout", daemon=True)
        self._reader.start()
        self._wait_ready(float(os.environ.get(ENV_START_TIMEOUT, "30")))

    def _read_stdout(self) -> None:
        assert self.process.stdout is not None
        for line in self.process.stdout:
            if self.port is None and line.startswith(READY_PREFIX):
                with contextlib.suppress(ValueError, KeyError, TypeError):
                    self.port = int(json.loads(line[len(READY_PREFIX) :])["port"])
                self._ready.set()
            elif not self._log.closed:
                try:
                    self._log.write(f"[stdout] {line}")
                    self._log.flush()
                except ValueError:  # closed by stop() meanwhile
                    return

    def _wait_ready(self, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        while not self._ready.wait(0.05):
            if self.process.poll() is not None or time.monotonic() > deadline:
                break
        if self.port is not None:
            return
        code = self.process.poll()
        self.stop()
        state = f"exited with {code}" if code is not None else f"not ready after {timeout:.0f}s"
        tail = self.log_tail()
        self.discard_workdir()
        # RuntimeError, like a Python create_app that refuses its configuration; the message carries the engine's.
        raise RuntimeError(f"bento-sidecar {state}: {tail}")

    def log_tail(self, limit: int = 4000) -> str:
        try:
            if not self._log.closed:
                self._log.flush()
            text = self.log_path.read_text(encoding="utf-8", errors="replace")
        except (OSError, ValueError):
            return ""
        return text[-limit:]

    def stop(self) -> None:
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGTERM)
            try:
                self.process.wait(STOP_TIMEOUT_SECONDS)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self._reader.join(timeout=2)
        if self._hold_worker:
            self._hold_worker = False
            _LOCKS.release(self.data_dir)
        if not self._log.closed:
            self._log.close()
        if self in _LIVE:
            _LIVE.remove(self)

    def run_worker_until(self, done: Any, *, timeout: float = 60.0, interval: float = 0.1) -> None:
        """Lets this data directory's worker run (a `worker` process on the same environment) until `done()`.

        The harness holds the worker lock while the server runs, so the server's in-process worker idles for good;
        the lock is handed to a separate worker process and taken back once `done()` is true."""
        if self._hold_worker:
            _LOCKS.release(self.data_dir)
        log = (self.workdir / "worker.log").open("a", encoding="utf-8")
        worker = subprocess.Popen(
            [*self.launcher, "worker"],
            cwd=self.workdir,
            env=self.env,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=log,
        )
        try:
            deadline = time.monotonic() + timeout
            while not done():
                if worker.poll() is not None:
                    raise AssertionError(f"worker exited with {worker.returncode}: {self._worker_log_tail()}")
                if time.monotonic() > deadline:
                    raise AssertionError(f"worker did not finish in {timeout:.0f}s: {self._worker_log_tail()}")
                time.sleep(interval)
        finally:
            if worker.poll() is None:
                worker.send_signal(signal.SIGTERM)
                try:
                    worker.wait(STOP_TIMEOUT_SECONDS)
                except subprocess.TimeoutExpired:
                    worker.kill()
                    worker.wait()
            log.close()
            if self._hold_worker:
                _LOCKS.acquire(self.data_dir)

    def _worker_log_tail(self, limit: int = 4000) -> str:
        try:
            return (self.workdir / "worker.log").read_text(encoding="utf-8", errors="replace")[-limit:]
        except OSError:
            return ""

    def discard_workdir(self) -> None:
        if os.environ.get(ENV_KEEP_LOGS) != "1":
            shutil.rmtree(self.workdir, ignore_errors=True)


# Settings -> engine environment -----------------------------------------------------------------------------------


def _env_value(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


def engine_environment(
    settings: Any,
    data_dir: Path,
    *,
    desktop_environ: Mapping[str, str] | None,
    guard_environ: Mapping[str, str] | None,
) -> dict[str, str]:
    """The process environment the Python app would see, plus the test's explicit `Settings` fields.

    Explicit fields go through the first environment alias of their registry entry, so the engine locks them the way
    an environment variable locks a setting. A desktop-mode engine ignores the environment for non-secret settings
    (policy: data dir, runtime mode, host and ports come through the bootstrap variables)."""
    from bento.adapters import process_secrets
    from bento.domain.settings_registry import SETTINGS_BY_KEY

    env = dict(os.environ)
    for name in sorted(settings.model_fields_set):
        value = getattr(settings, name)
        if value is None:
            continue
        definition = SETTINGS_BY_KEY.get(name)
        alias = definition.env_aliases[0] if definition is not None and definition.env_aliases else name.upper()
        env[alias] = _env_value(value)
    env["DATA_DIR"] = str(data_dir)
    if guard_environ is not None:
        for name in _GUARD_ENV:
            env.pop(name, None)
        env.update(guard_environ)
    if desktop_environ is not None:
        for name in _DESKTOP_ENV:
            env.pop(name, None)
        env.update(desktop_environ)
    # Secrets a test adopted into the Python process-private holder reach the engine through its environment, which
    # the sidecar adopts into its own holder at start.
    env.update(dict(process_secrets._values))
    env["BENTO_PARENT_PID"] = str(os.getpid())
    return env


# App and client stand-ins -----------------------------------------------------------------------------------------


class _Forbidden:
    """`app.state` / `app.dependency_overrides`: any use means the test injects Python objects."""

    def __init__(self, label: str) -> None:
        object.__setattr__(self, "_label", label)

    def __getattr__(self, name: str) -> Any:
        if name.startswith("__"):
            raise AttributeError(name)
        _skip(f"reads {self._label}.{name}")

    def __setattr__(self, name: str, value: Any) -> None:
        _skip(f"sets {self._label}.{name}")

    def __getitem__(self, key: Any) -> Any:
        _skip(f"reads {self._label}[...]")

    def __setitem__(self, key: Any, value: Any) -> None:
        _skip(f"sets {self._label}[...]")


class _AppState(_Forbidden):
    """`app.state`: injected Python objects skip the test, except a local storage pipeline over the app's own data
    directory on a local-backend app, which the engine builds the same way from the same files."""

    def __init__(self, app: RustApp) -> None:
        super().__init__("app.state")
        object.__setattr__(self, "_app", app)

    def __setattr__(self, name: str, value: Any) -> None:
        if name == "storage_pipeline" and self._app.matches_local_pipeline(value):
            return
        _skip(f"sets {self._label}.{name}")


class RustApp:
    """What `create_app(...)` returns in rust mode: a handle on a running engine process."""

    def __init__(
        self,
        settings: Any = None,
        *,
        desktop_environ: Mapping[str, str] | None = None,
        guard_environ: Mapping[str, str] | None = None,
        openapi: bool = True,
        launcher: list[str] | None = None,
    ) -> None:
        from bento.infrastructure.settings import Settings

        resolved = settings if settings is not None else Settings()
        explicit_dir = "data_dir" in resolved.model_fields_set or resolved.data_dir != _DEFAULT_DATA_DIR
        self._scratch: Path | None = None
        if explicit_dir:
            data_dir = Path(resolved.data_dir)
        else:
            # Python tests without a data_dir never touch /app/data; the engine needs a writable one.
            self._scratch = Path(tempfile.mkdtemp(prefix="bento-rust-data-"))
            data_dir = self._scratch
        self.settings = resolved
        self.data_dir = data_dir
        self.openapi_enabled = openapi
        # The Python side effect of create_app: sessions the test opens itself (seeding) capture changes the same way.
        from bento.adapters.sync import configure_change_capture

        configure_change_capture(resolved.storage_backend != "local")
        env = engine_environment(resolved, data_dir, desktop_environ=desktop_environ, guard_environ=guard_environ)
        # Started here, not at the first request: a Python create_app refuses a bad configuration immediately.
        try:
            self.server = RustServer(env, data_dir, launcher=launcher)
        except BaseException:
            self.cleanup()
            raise

    @property
    def state(self) -> Any:
        return _AppState(self)

    def matches_local_pipeline(self, components: Any) -> bool:
        settings = getattr(components, "settings", None)
        if settings is None or settings.storage_backend != "local" or self.settings.storage_backend != "local":
            return False
        return Path(settings.data_dir).resolve() == self.data_dir.resolve()

    @property
    def dependency_overrides(self) -> Any:
        return _Forbidden("app.dependency_overrides")

    def openapi(self) -> dict[str, Any]:
        """`FastAPI.openapi()`: the schema the engine serves."""
        assert self.server.port is not None
        response = httpx.get(
            f"http://127.0.0.1:{self.server.port}/openapi.json",
            headers={"Host": "127.0.0.1"},
            timeout=REQUEST_TIMEOUT_SECONDS,
        )
        response.raise_for_status()
        return response.json()

    def __getattr__(self, name: str) -> Any:
        if name.startswith("__"):
            raise AttributeError(name)
        _skip(f"reads app.{name}")

    def cleanup(self) -> None:
        if self._scratch is not None:
            shutil.rmtree(self._scratch, ignore_errors=True)


class _LoopbackTransport(httpx.HTTPTransport):
    """Sends every request to the engine's port; the `Host` header httpx derived from the test's URL is kept."""

    def __init__(self, port: int) -> None:
        super().__init__()
        self._port = port

    def handle_request(self, request: httpx.Request) -> httpx.Response:
        request.url = request.url.copy_with(scheme="http", host="127.0.0.1", port=self._port)
        return super().handle_request(request)


class RustTestClient(httpx.Client):
    """`starlette.testclient.TestClient` constructor and defaults over a real socket."""

    __test__ = False

    def __init__(
        self,
        app: Any,
        base_url: str = "http://testserver",
        raise_server_exceptions: bool = True,
        root_path: str = "",
        backend: str = "asyncio",
        backend_options: dict[str, Any] | None = None,
        cookies: Any = None,
        headers: dict[str, str] | None = None,
        follow_redirects: bool = True,
        client: tuple[str, int] = ("testclient", 50000),
    ) -> None:
        if not isinstance(app, RustApp):
            _skip("TestClient around an in-process Python ASGI app")
        assert app.server.port is not None
        self.app = app
        headers = {} if headers is None else dict(headers)
        headers.setdefault("user-agent", "testclient")
        super().__init__(
            base_url=base_url,
            headers=headers,
            cookies=cookies,
            follow_redirects=follow_redirects,
            transport=_LoopbackTransport(app.server.port),
            timeout=REQUEST_TIMEOUT_SECONDS,
        )

    def __enter__(self) -> RustTestClient:
        # Starlette's TestClient may enter its context after the first request; httpx refuses a used client.
        if self._state is httpx._client.ClientState.UNOPENED:
            return super().__enter__()
        return self

    def websocket_connect(self, *args: Any, **kwargs: Any) -> Any:
        _skip("websocket_connect")


def _web_client_factory(base_url: str, headers: Mapping[str, str]) -> type[RustTestClient]:
    """The defaults the root conftest gives TestClient (loopback base URL, web client header)."""

    class WebRustTestClient(RustTestClient):
        def __init__(self, app: Any, base_url: str = base_url, *args: Any, **kwargs: Any) -> None:
            kwargs.setdefault("headers", dict(headers))
            super().__init__(app, base_url, *args, **kwargs)

    WebRustTestClient.__name__ = "TestClient"
    return WebRustTestClient


# Pytest wiring ----------------------------------------------------------------------------------------------------

_APPS: list[RustApp] = []


def _create_app(settings: Any = None, **kwargs: Any) -> RustApp:
    app = RustApp(settings, **kwargs)
    _APPS.append(app)
    return app


@pytest.hookimpl(trylast=True)
def pytest_collection_modifyitems(items: list[pytest.Item]) -> None:
    for item in items:
        # nodeids are relative to the rootdir (apps/api); accept a run from the repository root too.
        nodeid = item.nodeid.replace("\\", "/").removeprefix("apps/api/")
        if not nodeid.startswith("tests/api/"):
            item.add_marker(pytest.mark.skip(reason="rust target: only tests/api runs against the engine"))
            continue
        reason = python_only_reason(nodeid)
        if reason is None and item.get_closest_marker("python_only") is not None:
            reason = "marked python_only"
        if reason is not None:
            item.add_marker(pytest.mark.skip(reason=f"python_only (rust target): {reason}"))


@pytest.fixture(autouse=True)
def _rust_servers() -> Iterator[None]:
    yield
    servers = list(_LIVE)
    for server in servers:
        server.stop()
    for server in servers:
        tail = server.log_tail()
        if tail.strip():
            # Captured output: pytest shows it only for failing tests.
            print(f"--- bento-sidecar log ({server.log_path}) ---\n{tail}")
        server.discard_workdir()
    while _APPS:
        _APPS.pop().cleanup()


def pytest_report_header() -> str:
    return f"bento target: rust ({os.environ.get(ENV_BIN, '')})"


def install(config: pytest.Config, *, base_url: str, headers: Mapping[str, str]) -> None:
    """Patch the app factory and TestClient before test modules import them, and register the plugin."""
    import fastapi.testclient

    import bento.interfaces.http.main as http_main

    binary = os.environ.get(ENV_BIN, "").strip()
    if not binary or not os.access(binary, os.X_OK):
        raise pytest.UsageError(f"{ENV_TARGET}=rust needs {ENV_BIN} pointing to an executable bento-sidecar")
    http_main.create_app = _create_app  # type: ignore[assignment]
    fastapi.testclient.TestClient = _web_client_factory(base_url, headers)  # type: ignore[assignment,misc]
    config.pluginmanager.register(sys.modules[__name__], "bento-rust-target")
