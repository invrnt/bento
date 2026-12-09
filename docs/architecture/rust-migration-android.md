# Rust migration: the Android engine (uniffi)

Status: wave 1 written (agent A27), not compiled yet. Wave 4 switches the app from Chaquopy to this crate. Parent
document: [rust-migration.md](rust-migration.md). Runtime contract: [android-runtime.md](android-runtime.md).

`apps/api/src/bento/interfaces/android/` is ported to `apps/engine/crates/bento-ffi/src/`:

| Python | Rust |
|---|---|
| `engine.py` | `engine.rs` (exported surface, tokio runtime, API, worker, events, status) |
| — (Chaquopy proxies, `adapters/android/bridge.call`) | `engine/bridges.rs` (uniffi foreign traits + adapters to the `bento_adapters::android` `*Bridge` traits) |
| `redaction.py` | `redaction.rs` (redaction patterns, redacting `tracing` writer, rotating file) |
| `server_proof.py` | `server_proof.rs` (`server_proof()`, axum middleware) |

## Exported surface (uniffi proc macros)

All functions are free functions exported with `#[uniffi::export]`; they block and are called from Kotlin's engine
thread (never from inside the engine runtime). Records and enums are `uniffi::Record` / `uniffi::Enum`; errors are
`EngineError` (`Config`, `State`, `Runtime`, each with `reason: String`).

| Python (`bento.interfaces.android.engine`) | uniffi (Rust) | Kotlin today (`ChaquopyEngineRuntime`) |
|---|---|---|
| `warm_up() -> str` (JSON) | `warm_up() -> String` (JSON `{stages_ms, engine, version, real_engine}`) | `warmUp()` |
| `configure(config: dict) -> dict` | `configure(config: EngineConfig, wrapping_key: Vec<u8>, bridges: HostBridges) -> Result<ConfiguredSummary, EngineError>` | `configure(config, wrappingKey)` |
| `migrate() -> dict` | `migrate() -> Result<MigrationReport, EngineError>` (`from_revision`, `to_revision`, `ran`, `ms`) | `migrate()` |
| `start_api(api_token, server_key) -> int` | `start_api(api_token: String, server_key: String) -> Result<i32, EngineError>` | `startApi(credentials)` |
| `start_worker(mode="full") -> dict` | `start_worker(mode: WorkerMode) -> Result<WorkerStartReport, EngineError>` (`WorkerMode::Full`/`Drain`) | `startWorker(mode)` |
| `run_worker_until(deadline_epoch_ms, kinds) -> dict` | `run_worker_until(deadline_epoch_ms: i64, kinds: Option<Vec<String>>) -> Result<WorkerRunReport, EngineError>` | `runWorkerUntil(...)` |
| `stop(timeout_ms=10000) -> dict` | `stop(timeout_ms: i64) -> StopReport` | `stop(timeoutMs)` |
| `on_event(kind, payload_json) -> bool` | `on_event(kind: String, payload_json: String) -> bool` | `onEvent(kind, payloadJson)` |
| `status() -> dict` | `status() -> EngineStatus` (`api_port: Option<i32>`, `worker`, `telegram`, `last_error`) | `status()` |
| `_reset_for_tests()` | `reset_for_tests()` (Rust only, not exported) | — |
| `EngineConfigError` / `EngineStateError` | `EngineError::Config` / `EngineError::State` (+ `Runtime` for backend failures) | exceptions |

`EngineConfig` carries the Python config keys except `wrapping_key` and `bridges`: `data_dir`, `platform`,
`no_backup_dir`, `cache_dir`, `environment`, `storage_backend`, `telegram_api_id`, `telegram_api_hash`, `relay_url`,
`site_url`, `app_version`, `device_name_default`, `migrations_dir`, `fake_telegram_dir`, `fake_telegram_url`,
`settings` (allow-listed debug overrides) and `openapi`. Unknown keys cannot exist with a typed record, so the
"Unknown config keys" check disappears; every other validation is kept (platform, missing keys, 32-byte key, fake
backend refused in production, override allow-list, idempotent fingerprint). The fingerprint covers which bridges
are present, not their identities: uniffi wraps the same Kotlin object in a new handle on every call, so a repeated
`configure` from the same process must still match.

### Host bridges

Each Kotlin interface of `dev.bento.engine.bridge` has a uniffi foreign trait (`#[uniffi::export(foreign)]`) with
the same methods in snake_case: `MediaTools` (`thumbnail`, `video_frame`, `pdf_page`, `metadata`), `Ocr`
(`available`, `recognize`), `MediaStoreSource` (`access`, `buckets`, `scan`, `changes`, `media_changes`, `exists`,
`open_fd`), `DeviceConditions` (`snapshot`, `time_zone_id`), `Notifier` (`emit`), `ContentImports` (`describe`,
`adopt`). Kotlin passes them in the `HostBridges` record (all optional), the Rust twin of `BridgeSet`. Failures are
`HostBridgeError.Failed(code, reason)`; `ForeignX` adapters hand them to A13's adapters as `BridgeException`, which
reduce them to the code (`unsupported`, `not_found`, `permission_denied`, `io`, `cancelled`). Any other Kotlin
exception (or unknown code, e.g. `key_lost`) becomes `io`. The `reason` is dropped at the boundary (it may hold paths
or content URIs) and `HostBridgeError`'s `Debug` prints only the code. File descriptors (`open_fd`, `adopt`) stay detached ints that the engine adopts and closes.

## Behaviour differences from Python

- One tokio runtime (2 worker threads) instead of one thread + asyncio loop each for API and worker. Worker crash
  restarts keep the 1/5/30 s backoff with the 5-minute window; a panic counts as a crash (`last_error =
  worker:panic`). `last_error` carries the domain error code instead of the Python exception class name.
- `start_api` returns once the listener is handed to the server task (the kernel already accepts); uvicorn's
  `limit_concurrency=64` is a semaphore middleware answering `503`. The 5 s keep-alive and the backlog of 64 are not
  configurable through `axum::serve` (gap; needs `hyper-util` + `socket2` if required).
- `stop` aborts a task that did not finish in time (Python left the thread running) but still reports `false`.
- `on_event("low_memory")` only wakes the worker (no GC in Rust).
- `configure` reads no process environment at all (`load_effective_settings_with(..., process_env = {})`). It does
  write two: `TMPDIR=<cache_dir>/tmp` (plus `tempfile::env::override_temp_dir`, once per process), because
  `std::env::temp_dir()` (Telegram album staging) would otherwise be Android's unwritable `/data/local/tmp`; and the
  debug override `BENTO_FAKE_TELEGRAM_MANUAL_LOGIN`, which the fake Telegram options read from the process
  environment (in Python this override never took effect).
- The worker runtime cannot flush the rate-limited Android notifier (`NotifierPort` has no `flush`), so the engine
  runs a 1 s flush task beside the worker (Python flushed on each idle pass of the worker loop).
- Redaction: same patterns and order. The redacting writer is the global `tracing` subscriber (installed by
  `warm_up`/`configure`); it cannot be removed, so `uninstall` detaches the sinks. There is no stdout/stderr capture
  (the engine never prints). The debug "mirror" writes to logcat on Android (`__android_log_write`, tag
  `bento-engine`, priority from the event level; `liblog` becomes a NEEDED library) and to stderr elsewhere. The early buffer keeps the newest 500 lines.
- `warm_up` compiles the redaction patterns and starts the runtime; the report says `"engine": "rust"` instead of a
  Python version.

## Kotlin changes for wave 4

1. Replace `ChaquopyEngineRuntime` with a `UniffiEngineRuntime` implementing `EngineRuntime` on the generated
   bindings (`System.loadLibrary` of `libbento_ffi.so`); drop `Python.start`, the JSON round trips and `PyObject`
   conversions: results are typed records.
2. `configure`: build `EngineConfig` from `EngineConfigWire` (map `debugOptions` into `fake_telegram_dir`,
   `fake_telegram_url` and `settings` exactly as today), pass the wrapping key `ByteArray` and a `HostBridges`
   built from `BridgeSet`.
3. Bridges: make each Kotlin bridge implement the generated foreign interface (or wrap it). The generated names are
   camelCase, so `videoFrame`, `pdfPage` and `openFd` stay; `media_changes` and `time_zone_id` become
   `mediaChanges`/`timeZoneId`; sizes are `Int`, ids and generations `Long` as today. Throw the generated
   `HostBridgeException.Failed(code, reason)` instead of `BridgeException`, or map in the wrapper.
   `DeviceKeyLostException` is unaffected (it stays inside `KeystoreKeyWrapping`, before `configure`).
4. `startWorker(mode)` passes the generated `WorkerMode` enum; `runWorkerUntil` reads `WorkerRunReport`
   (`remaining` is nullable: keep the `?: 0`); `status()` reads `EngineStatus`.
5. Map `EngineException.Config/State/Runtime` to the current error handling (`Degraded` reasons).
6. Build: remove the Chaquopy plugin, `python-wheels/`, the Python include list and `MigrationAssets` (the schema is
   embedded in the engine; `migrations_dir` is accepted and ignored); add the cargo-ndk build of `bento-ffi` per
   ABI and the uniffi Kotlin bindings generation.
7. The JVM tests keep their fakes (`EngineRuntime` fake unchanged); `BentoHttpTest` keeps the server-proof vector,
   also asserted in `server_proof.rs`.

## Open items for the orchestrator

- `uniffi::setup_scaffolding!();` must be in `bento-ffi/src/lib.rs` (crate root). The generated scaffolding uses
  `#[unsafe(no_mangle)]` and extern functions, so `bento-ffi` needs `unsafe_code` allowed (crate `[lints]` override
  or `#![allow(unsafe_code)]` in `lib.rs`).
- `bento-ffi/Cargo.toml` is missing: `axum`, `hmac`, `sha2`, `tokio-util`, `tracing-subscriber`, and `tempfile`
  as a normal (not only dev) dependency. `crate-type = ["cdylib", "rlib"]` is needed for Android.
- Seams assumed from crates not written yet when A27 ran: `bento_adapters::process_secrets::{put, clear}`,
  `bento_adapters::security::key_store::WRAPPING_KEY_ENV`, `bento_infrastructure::db::migrate::{create_private_dir,
  run_migrations(&Settings, Option<&Path>)}` returning a result with `as_dict()`,
  `bento_infrastructure::mtproto::wiring::vault_installed(&Settings) -> Result<bool, _>`,
  `bento_worker::runtime::{WorkerRuntime::new(Settings, WorkerRuntimeOptions) -> Result<_, DomainError>,
  WorkerRuntimeOptions { mode, .. }: Default, run(&self, CancellationToken), wake(&self), run_until(&self, i64,
  Option<Vec<String>>)}` with `RunResult::as_dict()`.
