# Rust differential suite

The Python HTTP API tests (`apps/api/tests/api`) double as the conformance suite of the Rust engine
([rust-migration.md](../architecture/rust-migration.md), wave 3). In rust mode each test talks to a real
`bento-sidecar api` process instead of the in-process FastAPI `TestClient`; the test files are unchanged.

## Running it

```sh
cd apps/engine && cargo build --release -p bento-cli --bin bento-sidecar   # the script builds nothing
scripts/rust-differential.sh apps/engine/target/release/bento-sidecar          # stops at the first failure
scripts/rust-differential.sh apps/engine/target/release/bento-sidecar --all    # full report
scripts/rust-differential.sh <bin> tests/api/drive -- -k quick_access          # a subset, extra pytest args
scripts/rust-differential.sh --python-control --all                            # harness baseline, no Rust
```

The script runs `uv run --extra dev --extra desktop pytest` in `apps/api` with `-p no:randomly`, one worker by default
(`--jobs 2` at most: every test starts a server), and writes `junit.xml`, `pytest.log` and `summary.md` to
`--out` (default `~/.cache/bento/rust-differential/<timestamp>`). `--python-control` points the same harness at the
Python launcher (`api --ephemeral` in a subprocess): a test that fails there is a harness limitation, not a Rust
divergence.

Without the script: `BENTO_TEST_TARGET=rust BENTO_RUST_BIN=<bento-sidecar> uv run pytest tests/api -p no:randomly`.
Other variables: `BENTO_RUST_START_TIMEOUT` (seconds, default 30), `BENTO_RUST_WORKER=1` (let the engine's worker
run), `BENTO_RUST_MIGRATE=1` (pass `--migrate`), `BENTO_RUST_KEEP_LOGS=1` (keep each server's log directory).

## How the harness works

`tests/conftest.py` calls `tests/rust_target.py` only when `BENTO_TEST_TARGET=rust`; the default run is untouched.

- `create_app(Settings(...), desktop_environ=..., guard_environ=...)` starts `bento-sidecar api --ephemeral` at once
  (a refused configuration raises `RuntimeError` with the engine's message, like Python) and reads the port from
  `BENTO_API_READY {"port":N}`. The fields the test set on `Settings` become environment variables (first alias in
  the settings registry), `data_dir` becomes `DATA_DIR` (a temporary directory when the test sets none), and the
  process environment, `desktop_environ`/`guard_environ` and the secrets held in `process_secrets` are passed on.
  The working directory is empty, so no `.env` is read.
- `TestClient` becomes an `httpx.Client` with the same constructor and defaults (`base_url`, `headers`, `json`,
  `files`, `stream`, `follow_redirects=True`). Requests go to the engine's port with the `Host` header of the test's
  `base_url`, as the in-process client sends it. `app.openapi()` fetches `/openapi.json`.
- While a server runs the harness holds `<data_dir>/worker.lock`, so the engine's in-process worker idles: the
  in-process `TestClient` runs no worker either, and tests assert intermediate states such as `blob_stored`.
- Servers stop (SIGTERM) after each test; a failing test prints the server log. `BENTO_PARENT_PID` makes a server
  exit if pytest dies.

## Python-only tests

Skipped in rust mode, with the reason in the report:

- **Listed in `PYTHON_ONLY`** (`tests/rust_target.py`): pure Python helpers (`test_host_parsing`, the OpenAPI
  exporter, the RAM probe); Python middleware around toy Starlette apps (the websocket guard tests in
  `test_request_guard.py` and `test_desktop_security.py`); tests driving the Python worker dispatcher or monkeypatched
  composition root (`test_android_http.py`, `test_activation_without_restart.py`, `test_document_text_search_api.py`,
  `test_composition_root_wires_the_stage_15_factories`, `test_default_wiring_reads_this_machine_and_the_platform`,
  `test_signatures_move_when_the_library_and_jobs_change`).
- **Marked `@pytest.mark.python_only`** in the test file.
- **At run time**: a test that sets or reads `app.state.*`, `app.dependency_overrides` or another FastAPI attribute
  (injected Python services: smart search activation kits, pairing devices, editable settings, storage maintenance,
  fake-cloud storage pipelines), or wraps a Python ASGI app in `TestClient`. One exception: a local storage pipeline
  over the app's own data directory on a local-backend app (`tests/api/spaces`) is accepted, because the engine builds
  the same one from the same files.

Tests that seed the database or the fake Telegram directory through Python adapters before or between requests do run:
the engine reads the same files.

## Known differences

- An environment variable locks a setting, so `/api/settings` reports the test's explicit `Settings` fields as
  locked; the Python test app has no settings snapshot. Saved setting rows apply in the engine and not in a Python
  `Settings(...)` object.
- A desktop-mode engine ignores the environment for non-secret settings (only data dir, runtime mode, host and ports
  pass), so `Settings(runtime_mode="desktop", storage_backend=...)` runs with the default backend.
- `create_app(openapi=False)` is not forwarded; websockets are not proxied.
