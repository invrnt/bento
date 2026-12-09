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

Writing a target-neutral setup (so a test runs in both modes):

- Prefer the app's own wiring over an injected service when the assertions do not depend on the fake: a migrated data
  dir plus `Settings(...)` (`storage_backend="local"` when the test injected a local storage pipeline).
- Seed state through files the engine also reads: rows written with Python repositories on `<data_dir>/db`, the fake
  Telegram directory (`fake_telegram_dir`), the key store read with `wiring.key_store(settings)`.
- Drive account and vault setup over HTTP (`/api/account/login/phone` + `/code`, `POST /api/vault`). Python keeps one
  Telegram runtime per process, so several such apps run one after another, each after `reset_telegram_runtime()`.
- Process environment reaches the engine (`monkeypatch.setenv` before `create_app`); `tests.rust_target.enabled()`
  lets a helper pick the per-target route when Python needs an injection the engine replaces with environment.

`tests/api/real_apps.py` holds the helpers for real apps on the fake cloud (fixture `fake_login` in
`tests/api/conftest.py`):

- `real_settings`, `sign_in`, `create_vault`: a migrated app on the fake backend, signed in and with a vault over HTTP.
- `peer_client(settings)`: a second app running at the same time as the test's own one. Rust mode starts one more
  sidecar; Python mode runs the Python launcher in a subprocess (`api --ephemeral`, `RustApp(launcher=...)`), since
  one Python process holds one Telegram runtime. The pairing journeys (relay, reverse relay, Telegram fallback) use
  it: the host is the in-process app, the guest the peer.
- `run_jobs_until(client, settings, done)`: background jobs until `done()`. Python mode runs the Python job
  dispatcher over the app's storage pipeline; rust mode hands the harness's worker lock to a `bento-sidecar worker`
  process on the server's environment (`RustServer.run_worker_until`) and takes it back after.
- Observable state instead of in-memory spies: blob refs and the cache through a remote-less local pipeline
  (`original_ref`, `make_remote_only`, `cached_path`), the vault messages in the fake cloud directory
  (`remote_parts_exist`), an unreachable Telegram through the fake cloud's fault file (`cut_network`), and the
  device and vault keys from each app's key store (`stored_secrets`, `vault_keys`).

Still Python-only by design:

- `test_storage_maintenance_api.py`: route-shape tests over a fake service whose numbers (connected, 7 Telegram blobs,
  2048 reclaimable bytes, one recent file skipped) no real data directory produces without rebuilding the fake;
  real reclaim behavior is covered by the storage pipeline integration tests.
- The smart search activation kits (`test_smart_search_api.py`, `test_smart_search_glue_api.py`): besides a tiny
  catalog and a fake model host, the tests drive the injected service directly (`runtime_ready`, `indexed`, the
  recording job queue and hooks, host RAM and platform probes, the provider switch lock). Neither backend can point
  its model catalog or downloader elsewhere: Python reads the packaged `manifest.json` (`load_model_catalog` takes a
  path only from code) and the engine embeds it with `include_str!`. A test-only `BENTO_MODEL_MANIFEST_PATH` (same
  name in both settings registries) would let the catalog point at a fake host, but it needs a Rust settings change
  (`bento-infrastructure/src/settings.rs`) and would still leave the service-internal steps above Python-only.
  `test_env_locked_provider_is_reported_and_refused` stays marked: the Python test app has no settings snapshot.

## Known differences

- An environment variable locks a setting, so `/api/settings` reports the test's explicit `Settings` fields as
  locked; the Python test app has no settings snapshot. Saved setting rows apply in the engine and not in a Python
  `Settings(...)` object.
- A desktop-mode engine ignores the environment for non-secret settings (only data dir, runtime mode, host and ports
  pass), so `Settings(runtime_mode="desktop", storage_backend=...)` runs with the default backend.
- `create_app(openapi=False)` is not forwarded; websockets are not proxied.

## Mixed-engine vault interop

`scripts/rust-interop.sh <bento-sidecar> [--order python-first|rust-first|both] [--fake-server python|rust]
[--checks <groups>] [--keep]` checks the wire-format invariant end to end: one Python device (launcher `migrate`, API
and worker processes, as `tests/e2e/harness.py` runs them) and one Rust device (`bento-sidecar api --migrate`,
in-process worker) share one vault through one `fake-telegram-serve` (`BENTO_FAKE_TELEGRAM_URL`) and the in-process
relay double. Per role order the creator signs in by QR and creates the vault and the joiner (manual login) pairs by
code over the relay; then independent check groups run (a failed one is reported and the rest still run), most of
them once in each direction. Every library check ends with both devices returning the same `library_snapshot`
(folders, assets with folder and favorite, albums with members, trash) through the HTTP API:

- `transfer`: a document and a real JPEG go up on one side; the other lists them with the same metadata, downloads
  them byte-identical (also a Range), and serves the same thumbnail bytes.
- `rename`: rename, trash and restore round trip.
- `albums`: create and add on one device, rename and add on the other, remove an item, delete the album (its photos
  stay; both answer the deleted album with the same status).
- `favorites`: favorite a photo and a document on different devices; both show the same favorites timeline and
  quick-access `starred`; unfavorite on the other device.
- `folders`: create and nest, upload into a folder, move assets, rename; pin and unpin
  (`PUT/DELETE /drive/folders/{id}/pin`) checked as device-local (`pin_position` is not a synced field): the pinning
  device's quick access keeps order, renames and child counts, the other device shows no pins; delete a folder (its
  contents disappear and its pin drops, a pinned live subfolder keeps its own), restore it, delete it again and purge
  it from the trash (contents gone on both).
- `purge`: trash on one device, purge on the other; the parts leave the Files channel and both report the asset gone.
- `concurrent`: interleaved conflicting edits on both devices without waiting (two renames of one file and of one
  folder, favorite/unfavorite, move, album add, then trash vs rename) converge to one state with identical fields.
- `backup`: a folder backup source on each device reaches the other byte-identical; a document posted to the Inbox
  channel is imported exactly once while both devices poll it.
- `removal`: a third device (the joiner's engine) paired by the creator uploads a file, the creator removes it: the
  vault header epoch advances, both remaining devices drop it from `/devices`, read the pre-rotation file (never
  cached locally) and each other's post-rotation uploads; the removed device is signed out and receives nothing new.

Then both sync statuses end `idle` with no pending ops and the Rust device restarts without signing in again. About
6 min per order; it builds nothing and never touches real Telegram or the network. Not covered: shared (family)
spaces, which have no HTTP API yet (only the `personal` space is mounted until Stage 34).
