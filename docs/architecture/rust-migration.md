# Rust migration of the backend

> **Status: complete.** The backend is the Rust engine in `apps/engine`; `apps/api` and the Python tooling (uv, Ruff,
> import-linter, pytest, PyInstaller, Chaquopy) are removed. This document is now the historical record of the
> migration: the Python paths, waves and agent tables below describe how it was done, not the current repo. Current
> layout: [repo-structure.md](repo-structure.md) and [boundaries-layers.md](boundaries-layers.md).

Original status: in progress on `feature/rust-migration`. Owner decision 2026-12-08. The Python backend
(`apps/api/src/bento`, ~58k lines) is ported to Rust in `apps/engine` (Cargo workspace). Goals: one process instead of
three (API + worker as tokio tasks), ~20-40 MB RSS for the headless daemon instead of ~220 MB, a single static-ish
binary, and later an Android engine through uniffi instead of Chaquopy. Python stays the reference until the Rust engine
passes the differential suite; Juan validates the app end to end after the last wave.

## Invariants (must not change)

- HTTP API: byte-compatible with `apps/engine/contracts/openapi.json` (exported from Python at the branch point; same
  paths, methods, status codes, JSON field names, error model `docs/api/error-model.md`). The web, desktop and Android
  clients are not changed.
- On-disk data: open an existing `DATA_DIR` created by Python (blob cache, `secure/`, settings files). The engine
  upgrades a catalog from any Alembic revision (`0001` onward; released builds ship `0013`) to head
  `0016_folder_pin_position` in place, with the same SQL Alembic runs, and keeps `alembic_version` current so Python
  can still open it.
- Wire formats: everything stored in Telegram (vault, sync log, envelopes, thumbnail packs, stream AEAD segments) and
  the pairing protocol (SPAKE2 Ed25519 group, confirmations, relay messages) are bit-identical. Checked with conformance
  vectors exported from Python (`apps/engine/conformance/`).
- Telegram session: reuse the Telethon session (auth key, DC) so devices do not sign in again.
- Security rules of AGENTS.md: loopback only, no secrets in logs, path/MIME validation.

## Layout

| Python | Rust crate | Notes |
|---|---|---|
| `domain/` | `bento-domain` | no IO, no async |
| `ports/` | `bento-ports` | traits |
| `adapters/` | `bento-adapters` | one module dir per adapter package |
| `application/` | `bento-application` | depends on domain + ports only |
| `infrastructure/` | `bento-infrastructure` | composition root (`services.rs`), settings, runtime |
| `interfaces/http/` | `bento-http` | axum |
| `interfaces/worker/` | `bento-worker` | tokio tasks in the same process |
| `interfaces/cli/` + `interfaces/desktop/` | `bento-cli` | bins `bento` and `bento-sidecar` (drop-in for the desktop) |
| `interfaces/android/` | `bento-ffi` | uniffi (later wave) |

## Porting conventions (every agent follows these, so modules written in parallel fit together)

1. **Paths mirror Python 1:1.** `bento/<layer>/a/b.py` → `<crate>/src/a/b.rs`; a package `a/` → `a/mod.rs` (its
   `__init__.py` content and `pub mod` lines for its children). `main.py` is `main.rs` declared as
   `#[path = "main.rs"] pub mod main_module;`. The crate `lib.rs` files are owned by the orchestrator; the `mod.rs` of a
   package belongs to the agent that owns that package.
2. **Names mirror Python.** Class `FooBar` → `FooBar`; function/method `do_it` → `do_it`; constant `MAX_X` → `MAX_X`;
   module-level function stays a free function. Cross-module references use the full path of the Python import, e.g.
   `from bento.application.sync.engine import SyncEngine` → `use bento_application::sync::engine::SyncEngine;`.
   Reserved words get raw identifiers (`r#type`) or a trailing underscore for fields (`type_`) with
   `#[serde(rename = "type")]`.
3. **Types.** `@dataclass` → `struct` with `pub` fields, `#[derive(Debug, Clone, PartialEq)]` (+ `Serialize,
   Deserialize` when it crosses JSON/SQLite/Telegram; `Eq/Hash` when used as keys). `str` → `String`, `int` → `i64`
   (sizes/counters `i64` too, to match SQLite), `float` → `f64`, `bytes` → `Vec<u8>`, `X | None` → `Option<X>`,
   `list` → `Vec`, `dict[str, Any]` → `serde_json::Map<String, Value>`, `datetime` → `chrono::DateTime<Utc>`, `Path` →
   `PathBuf`, `StrEnum` → `enum` with `#[serde(rename_all = "snake_case")]` or explicit renames to the exact Python
   strings plus `fn as_str(&self) -> &'static str` and `FromStr`. Keyword-only args with defaults → a `…Options`
   struct with `Default`, or plain params when there are ≤ 3.
4. **Async.** A function/method is `async` in Rust iff it is `async def` in Python. Traits for ports are
   `#[async_trait::async_trait] pub trait FooPort: Send + Sync`, injected as `Arc<dyn FooPort>`. Python
   `asyncio.to_thread(f)` → `tokio::task::spawn_blocking`. `asyncio.Event/Lock/Queue` → tokio equivalents.
5. **Errors.** `bento_domain::errors::DomainError { code: String, message: String, details: serde_json::Map<String,
   Value> }` implements `std::error::Error`. Each Python subclass `FooError(DomainError)` → a constructor
   `DomainError::foo(...)` (snake_case of the class name without `Error`, e.g. `DomainError::asset_not_found(id)`) and
   a `pub const FOO: &str` code; callers match on `err.code`. Other exception classes defined in a module become a
   `thiserror` enum/struct in that module, with `impl From<…> for DomainError` when Python let them surface as domain
   errors. Fallible functions return `Result<T, DomainError>` unless the module defines its own error. No panics for
   expected failures; no `unwrap()` outside tests and invariants that cannot fail.
6. **Persistence.** SQLite through `rusqlite` (bundled; FTS5 enabled; `sqlite-vec` registered at connection open).
   `bento_adapters::db` owns the `Database` handle (connection pool, `with_conn`, `transaction`, pragmas, schema
   creation/upgrade, the Alembic revision check). Repositories take `&Database`/`Database` (cheap `Clone`). Async code
   calls blocking DB work through `spawn_blocking` where Python awaited it.
7. **Logging.** `tracing` with the same messages and levels; never log secrets (see AGENTS.md).
8. **Tests.** Port the Python unit tests of the module you own into `#[cfg(test)] mod tests` at the bottom of the same
   file (or `tests/` helpers in your own module dir). Use the conformance vectors for crypto and wire formats.
9. **Dependencies.** Only what `apps/engine/Cargo.toml` `[workspace.dependencies]` and your crate's `Cargo.toml` list.
   Need another crate? Say so in your report; do not edit `Cargo.toml` or `lib.rs`.
10. **Comments.** Keep the useful Python docstrings as `///` docs; no "ported from" noise beyond the file header.

## Runtime parity notes

- **Version.** `bento_domain::APP_VERSION` is the repository `VERSION` file read at build time (`include_str!`).
  `bento --version`, the CLI client header, the daemon endpoint/status and the `app_version` setting (API, probe) all
  use it; the Cargo workspace version is internal. `bento-ffi` still reports `CARGO_PKG_VERSION` in its status.
- **Threads.** `bento` and `bento-sidecar` build their tokio runtime with 2 worker threads
  (`launcher::build_runtime`); `TOKIO_WORKER_THREADS` overrides it. Media, OCR, text extraction, crypto and the
  sync adapters run on `spawn_blocking`; most other repositories still run their short SQLite statements inline on a
  worker (as Python ran them on its event loop), bounded by the 5 s busy timeout.
- **Journal mode.** Writable catalog handles and the migration runner put the catalog in WAL with
  `synchronous=NORMAL` (`db::engine::enable_wal`, best effort; the mode persists in the file). In the default
  rollback journal a long write, such as a sync snapshot applied in 500-entity chunks, locked out every reader and
  API routes failed with `database is locked` (issue #225). Read-only handles leave the mode alone.
- **Logging.** `bento daemon run` and the sidecar share `launcher::DEFAULT_LOG_FILTER` (`RUST_LOG` overrides it).
  The daemon writes the engine's `tracing` lines to the profile's `daemon.log`, next to its supervisor lines (Python's
  API and worker children wrote to `api.log` / `worker.log`).
- **Telegram resolvers.** `ChatsResolver`, `TransportResolver` and `AccountResolver` return
  `Result<Option<_>, DomainError>` like `TelegramResolver`: a Telegram runtime that cannot be built surfaces its own
  error code (Python's resolver raises), not `storage_unavailable`.
- **Trash purge order.** Service: per item, expand -> purge blobs -> remote `delete_ref` (each blob marked
  remote-deleted right after) -> catalog rows -> local cache/copies -> search indexes. Catalog rows: thumbnails,
  album items, blob parts and refs, `backup_files` skipped, queued/retrying jobs, assets, folders (children first).
  This is Python's executed SQL order (checked with the SQLAlchemy echo: the ORM flushes `DELETE FROM assets` at
  commit, after the bulk `backup_files`/`jobs` statements), not its source order. Pinned by
  `purge_runs_remote_then_catalog_then_local_then_index` and `purge_drops_pending_jobs_before_the_asset_row`.
- **EXIF text tags stored as lists (repaired).** Before the fix in `media::metadata::pillow_value`, ASCII tags whose
  Pillow tag length is not 1 (`GPSLatitudeRef`, `GPSLongitudeRef`, `GPSDateStamp`, ...: `exif::LISTED_TEXT_TAGS`)
  were stored as `["S"]`, so `gps_lat`/`gps_lon` lost their sign and the GPS date gave `exif_zone` instead of
  `exif_gps` capture times. Reads accept the list shape (`exif::text_value`). `db::exif_repair` unwraps the tags and
  recomputes the coordinates, and moves `exif_zone` captures to `exif_gps` when the GPS date allows it (user dates are
  never touched). It runs once per catalog as the first post-head data repair (`migrations::DATA_REPAIRS`, counted in
  `PRAGMA user_version`; new catalogs start with it done) from `engine::upgrade` and `run_migrations`, and writes no
  sync ops or field clocks: every device repairs its own copy to the same values. Sync apply repairs asset ops from
  peers still on the old engine the same way, rewriting only the fields the op carries. Residual: a peer op that
  carries `taken_*` without `created_at` keeps its `exif_zone` capture.

## Waves

| Wave | When | Content |
|---|---|---|
| 0 | done | workspace, crate skeleton mirroring Python, pinned dependencies, `contracts/openapi.json`, this document |
| 1 | done 2026-12-08 | 28 writing agents in parallel, ownership below; nobody compiles |
| 2 | done 2026-12-08 | whole workspace compiles; 1,547 unit tests pass. Application-layer port traits that adapters implement moved to `bento-ports` (re-exported from the old paths) |
| 3 | in progress (desktop sidecar swap, differential 148/0, mixed-engine vault done) | differential suite: Python `tests/api` against the Rust server; mixed Python/Rust devices in one vault; desktop sidecar swap; packaging; CI job |
| 4 | in progress | Android engine through uniffi (replaces Chaquopy), emulator journeys |
| 5 | in progress | remove Python entirely (owner decision 2026-12-08); see "Wave 5" below |

## Wave 1 ownership

Each agent owns the Rust files that mirror the Python paths listed (and nothing else).

| Agent | Python source it ports |
|---|---|
| A01 | `domain/`: account, activity, asset_sources, assets, backup, device, devices, drive_paths, drive, errors, events, exif, file_io, filenames, imports, indexing, jobs, manifest, media_buckets, pairing, photo_layout, photos, photo_time |
| A02 | `domain/`: search, search_parser, search_scoring, search_terms, security, settings, settings_registry, smart_search, spaces, storage, sync, sync_codec, sync_index, sync_merge, sync_state, telegram, thumbnail_pack, trash, vault |
| A03 | `ports/` (all) |
| A04 | `adapters/security/` + conformance vectors exporter (`apps/api/scripts/export_conformance.py` → `apps/engine/conformance/*.json`) |
| A05 | `adapters/db/`, `adapters/repositories/`, `adapters/jobs/`, `adapters/settings/`, `adapters/manifest/`, `infrastructure/db/` + `bento-adapters/src/db/schema.sql` (Alembic head) |
| A06 | `adapters/storage/`, `adapters/backup/` |
| A07 | `adapters/sync/` |
| A08 | `adapters/search/`, `adapters/text/` |
| A09 | `adapters/media/`, `adapters/ocr/`, `adapters/embeddings/` |
| A10 | `adapters/models/`, `adapters/runtime/`, `infrastructure/models/`, `infrastructure/embedding_setup.py`, `infrastructure/runtime.py` |
| A11 | `adapters/telegram_mtproto/`, `infrastructure/mtproto/`, `infrastructure/telegram/` (grammers) + gap report |
| A12 | `adapters/fake_telegram/` |
| A13 | `adapters/pairing/`, `adapters/android/`, `infrastructure/loopback.py`, `infrastructure/parent_watch.py` |
| A14 | `application/sync/`, `application/events.py`, `application/jobs.py`, `application/activity.py`, `application/work_budget.py` |
| A15 | `application/pairing/`, `application/devices.py`, `application/account.py` |
| A16 | `application/vault.py`, `application/trash.py`, `application/sharing.py`, `application/inbox.py`, `application/telegram_import.py`, `application/spaces.py` |
| A17 | `application/backup.py` (or `backup/` if split upstream), `application/photos.py`, `photo_placement.py`, `photo_selection.py`, `photo_versions.py` |
| A18 | `application/smart_search/`, `application/search/` |
| A19 | `application/indexing/`, `ingestion/`, `media/`, `thumbnail_packs.py`, `storage_pipeline.py`, `storage_maintenance.py`, `infrastructure/storage_pipeline.py`, `infrastructure/storage/` |
| A20 | `application/settings.py`, `content.py`, `content_imports.py`, `upload.py`, `drive.py`, `drive_paths.py`, `infrastructure/settings.py` |
| A21 | `infrastructure/services.py` (composition root) + `interfaces/worker/` |
| A22 | `interfaces/http/`: main, request_guard, host_resources, qr, export_openapi, routes, routes_common, routes_account, routes_activity, routes_addons, routes_android, routes_assets, routes_backup, routes_content, routes_dev, routes_devices |
| A23 | `interfaces/http/`: routes_drive, routes_drive_paths, routes_events, routes_jobs, routes_pairing, routes_photos, routes_search, routes_settings, routes_smart_search, routes_sync, routes_system, routes_telegram, routes_trash, routes_vault |
| A24 | `interfaces/cli/` core (app, catalog, client, completion, context, daemon, errors, local_files, main, output, paths, profiles, qr, target, transfer, `__main__`) + `interfaces/desktop/` + `src/bin/*.rs` |
| A25 | `interfaces/cli/i18n.py` + `cli/commands/`: `__init__`, common, account, addons, agent, backup, devices, drive |
| A26 | `cli/commands/`: pairing, photos, runtime, search, settings, setup, sync, telegram, transfer_cmds, trash, vault |
| A27 | `interfaces/android/` → `bento-ffi` (uniffi surface equivalent to `engine.py`) |

Shared seams decided here:

- `bento_http::main_module::AppState` (A22) is the axum state: `Arc<bento_infrastructure::services::Services>` plus
  runtime settings and the request-guard tokens. A23 routers are `pub fn router() -> axum::Router<AppState>` per
  `routes_*` module, merged by A22 in `routes.rs`.
- `bento_infrastructure::services::Services` (A21) holds every application service and adapter as fields named like
  the Python container attributes.
- Single process: `bento daemon run` / `bento-sidecar api` start the HTTP server and the worker loops as tokio tasks
  in one runtime (`bento_worker::runtime::WorkerRuntime`). `bento-sidecar` keeps the Python CLI surface (`api`,
  `worker`, `migrate`, `probe`) so the desktop can swap binaries in wave 3.

## Wave 4 contracts (Android)

- `bento-ffi` is the Android engine: a `cdylib` built per ABI with `cargo ndk` (`arm64-v8a`, `x86_64`, API 26) and
  loaded through JNA by uniffi 0.33's Kotlin bindings. `bento-adapters`' `heif` feature is off for it (only
  `bento-cli` enables it); Android decodes HEIC through the `MediaTools` bridge as before. PDFium is not bundled.
- Bindings: `cargo run -p bento-ffi --features bindgen --bin uniffi-bindgen -- generate --library
  <host or ABI libbento_ffi.so built without strip> --language kotlin --out-dir <dir>`. Release `.so` files are
  stripped, so bindings come from the host debug library. Package `dev.bento.engine.ffi` (`crates/bento-ffi/uniffi.toml`).
- The Kotlin side keeps `EngineRuntime` unchanged. `RustEngineRuntime` implements it on the generated functions
  (`warmUp`, `configure`, `migrate`, `startApi`, `startWorker`, `runWorkerUntil`, `stop`, `onEvent`, `status`), and the
  Kotlin bridges are handed to Rust as the `bento-ffi` foreign traits (`MediaTools`, `Ocr`, `MediaStoreSource`,
  `DeviceConditions`, `Notifier`, `ContentImports`).
- Gradle property `bentoEngine` = `python` | `rust` selects the runtime (`BuildConfig.ENGINE_KIND`). With `rust` the
  Chaquopy plugin, the Python source sync and the wheels are not applied. The default flips to `rust` once the
  emulator journeys pass on it.
- Migrations are embedded in the Rust binary: `EngineConfig.migrationsDir` is ignored by the Rust runtime.

## Wave 5: no Python left (owner decision 2026-12-08)

The repo is young with very few users, so no compatibility layer for Python-era tooling is kept. Kept for real
installs only: catalog upgrades from any Alembic revision (`alembic_version` stays the revision table) and the
Telethon-format session file.

Decisions:
- Tests are Rust. Every Python test in `apps/api/tests` is audited: covered by an existing Rust test, ported, or
  dropped as Python-internal (listed in the agent report). Ported tests live in the crate that owns the code
  (`#[cfg(test)]` modules or `crates/<crate>/tests/*.rs`), use the fake Telegram backend, and never touch the network.
- Repo tooling (release tool, README generator, setup, seed, doctor, smoke, benchmarks) is TypeScript run by Bun,
  each with `bun test` tests. Same command names and flags as before.
- Desktop OCR addon `bento-ocr` is a Rust binary (`crates/bento-ocr`): ONNX Runtime with the PaddleOCR models RapidOCR
  used, same CLI (`bento-ocr <image>`) and JSON output, so the engine adapter is unchanged.
- Desktop, Android, CLI installers and CI build only the Rust engine; the `python` options, PyInstaller, Chaquopy,
  wheels, uv, Ruff, import-linter and the differential/interop harness are deleted once the ports land.
- `apps/api` is deleted last, after the test ports pass.

| Agent | Owns |
|---|---|
| T1 | `tests/api`, `tests/cli` -> `bento-http/tests`, `bento-cli` tests |
| T2 | sync (unit + integration) |
| T3 | fake_telegram, telegram_vault, telegram_mtproto, storage_pipeline, storage |
| T4 | pairing, security, devices, android, e2e, smoke |
| T5 | embeddings, search, smart_search, models, ocr, indexing |
| T6 | photos, media, backup, db, migrations, jobs, worker, activity, drive, drive_paths, contracts, domain, ingestion, events, trash, top-level test files |
| R1 | `scripts/release` -> TypeScript/Bun |
| R2 | readme generator, setup, seed, doctor, smoke, benchmark, pre_commit scripts, Android e2e host helpers and benchmark summary |
| O1 | `crates/bento-ocr`, `scripts/build-addons.sh` |
| P1 | Android: Rust engine only |
| P2 | Desktop: Rust engine only; install/packaging scripts |
| P3 | CI workflows, local-ci, Makefile, pre-commit, lint config |

## Measurements

- 2026-12-08, laptop (x86_64 Linux), release build: `bento` 33 MB, `bento-sidecar` 31 MB (dynamically linked to
  libheif/libde265). Headless `bento-sidecar api --migrate` with the in-process worker, local storage, after ~60
  requests and 15 s idle: **29 MB RSS**, 17 threads (Python: ~220 MB across three processes). Differential suite:
  117 passed, 0 failed, 78 skipped (`python_only`).
- 2026-12-08, node01 (Debian 13, 4.8 GB RAM, libheif 1.23 from apt): release build 10.5 min at `CARGO_BUILD_JOBS=2`,
  peak ~2.4 GB. Idle daemon (`bento daemon run`, fake backend, 5 min): Python 3 processes, 218 MB RSS / 168 MB PSS,
  ready in ~2.1 s; Rust 1 process, **28 MB RSS / 26 MB PSS**, 6 threads, ready in 0.14 s. A copy of the node01 Python
  data dir (2062 assets, at 0013) upgraded to 0016 with counts unchanged and served `status`, `ls`, `devices`, `photos`.
- 2026-12-08, laptop desktop app on the Rust sidecar with the real library (2046 files, 21.8 GB, real Telegram):
  one ~62 MB process, API ready 31 ms after spawn. Differential: 148 passed, 0 failed, 47 skipped.
- 2026-12-08, Android: `bento-ffi` for arm64-v8a (API 26, NDK 28, release, thin LTO, stripped): 24.8 MB `.so`,
  NEEDED only libc/libm/libdl.
