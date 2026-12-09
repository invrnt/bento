# Android Runtime Architecture

Status: binding for the Android app. Product contract: `product/android.md`. Protocol: `architecture/telegram-first.md` (unchanged; Android is one more device).

## 1. Decision

> **Migration in progress.** The backend is moving to the Rust engine (`architecture/rust-migration.md`, Wave 4).
> Android builds either runtime from the same Kotlin app, selected at build time by the Gradle property `bentoEngine`
> (`python` = this document's Chaquopy runtime, still the default; `rust` = `apps/engine/crates/bento-ffi` through
> uniffi + JNA, §4.2). The default flips to `rust` once the emulator journeys pass on it.

**Native Kotlin + Jetpack Compose UI on top of the existing Python backend, embedded in the app process with Chaquopy.** The phone runs the same `apps/api/src/bento` package as the desktop sidecars: the same domain, sync engine, crypto, pairing, Telethon transport, SQLite schema, and migrations. Kotlin owns everything the user touches and everything that is an Android system API; Python owns everything that is Bento.

Why:

- The Telegram-first protocol (epochs, floors, edited-message rules, grant authentication, HLC bounds, snapshot digests) is a security contract with hundreds of hardened rules and 800+ tests. A second implementation would drift; `repo-structure.md` already forbids a second backend.
- Kotlin + Compose (not React Native, Capacitor, or a WebView of `apps/web`) is the only way to hit the product bar: 120 Hz grids of 100k items, shared-element viewer transitions, predictive back, system photo picker, share targets, WorkManager/user-initiated jobs, MediaStore, Keystore, TalkBack-grade semantics.
- The UI talks to the backend through the **existing HTTP contract** on loopback, so `api/*.md` stays the single API and the desktop's request guard and token model are reused.

Rejected: React Native/Capacitor (the deferred note in `product/telegram-first-experience.md`; UX ceiling, still needs a native core), WebView of `apps/web` (desktop-shaped UI), Kotlin rewrite of the core with TDLib (drift, duplicate security surface; §12).

## 2. Process topology

```txt
Android app process (single process, com.<org>.bento)
├─ Kotlin UI — MainActivity (Compose), ShareActivity (translucent), QS tile, shortcuts
│   └─ core/data repositories ──HTTP/SSE──┐
├─ BentoEngine (Kotlin) — owns the embedded interpreter lifecycle
│   └─ Chaquopy Python runtime            │
│       ├─ API: FastAPI on uvicorn ◄───────┘  127.0.0.1:<ephemeral>, bearer token
│       ├─ Worker: job loop (same process, own asyncio loop/thread)
│       └─ Telethon clients (API + worker copies of one StringSession)
├─ Host bridges (Kotlin objects called from Python adapters via Chaquopy)
│   KeyWrapping · MediaTools · Ocr · MediaStoreSource · DeviceConditions · Notifier
└─ Background: WorkManager workers, user-initiated data transfer jobs (14+), dataSync FGS (≤ 13)
```

- One process. No `:remote` processes (the interpreter and SQLite must be single-owner).
- API and worker run on separate Python threads with separate asyncio loops, exactly mirroring the desktop's two sidecars, so backend code paths are identical. Each opens its own Telethon client from the shared `StringSession` (`telegram-first.md` § Process Topology).
- The API binds `127.0.0.1` on an ephemeral port (`bento.interfaces.android.engine` reuses `bind_loopback_listener`). Every request needs `Authorization: Bearer <token>`; the request guard also checks `Host`. Other apps on the phone can reach loopback ports; without the token they get `401`. uvicorn caps connections (`limit_concurrency=64`, backlog 64, 5 s keep-alive) so they cannot flood it. Unix domain sockets are not used.

### 2.1 Per-start credentials and server proof (SEC-01)

Another app can bind a loopback port the moment Bento's listener frees it (idle stop, API crash, stall restart) and receive whatever the client sends there. So the client never trusts a port by itself:

- **Credentials per API start.** Kotlin generates a fresh `ApiCredentials(token, serverKey)` (two independent 32-byte `SecureRandom` values, base64url) for every `start_api(api_token, server_key)` call: engine start, restart after the idle stop, and stall or identity-failure restarts. `configure` no longer takes a token. New credentials replace a running server (new port); the same ones return its port. A token therefore dies with the server that accepted it: one captured by a squatter is useless against the next start. Both values are registered for redaction on both sides and never leave memory.
- **One snapshot.** `EngineState.Ready(port, token, serverKey, mode)` changes as a whole. `LoopbackAuthInterceptor` reads one snapshot per request and attaches the token only when the request URL is `http://127.0.0.1:<that port>`; a request built for an older port goes out without it.
- **Leave Ready first.** `stopNow` sets `Stopped` before `runtime.stop()` closes the listener; `reportStall` sets `Degraded(STALLED)` before probing. No request is sent to a port that is closing or being checked.
- **Server proof.** Each request carries `X-Bento-Nonce` (16 random bytes); the engine's `ServerProofMiddleware` (outermost ASGI layer, so 401s are signed too) answers `X-Bento-Proof = base64url(HMAC-SHA256(serverKey, "bento-server-proof-v1|<port>|<nonce>"))`. The key never crosses the socket and the port is bound into the MAC, so neither a squatter nor a relay to the real API's new port can forge it. A missing or wrong proof: the interceptor closes the response unread, throws `UnverifiedServerException`, and `BentoEngine.reportUnverifiedServer(port)` leaves Ready at once and restarts the API with new credentials. Both implementations share a test vector (`BentoHttpTest`, `test_security_review_findings.py`).
- Residual: the first request to a squatted port still carries the (by then dead) token and its body; the proof check stops everything after it. The listener is only freed by a stop or a crash, and the client leaves Ready before a stop.

## 3. Engine lifecycle

`BentoEngine` is an application-scoped singleton with reference-counted **holders**:

| Holder | Acquired by | Engine mode |
|---|---|---|
| `ui` | `MainActivity`/`ShareActivity` started | API + worker (full) |
| `work:<name>` | a WorkManager worker or UIDT job running | worker; API started lazily only if a bridge-facing endpoint is needed |
| `transfer` | an active user-initiated transfer | worker |

- `Application.onCreate` starts the interpreter on a background thread immediately (`warm_up()` imports the heavy modules in a fixed order); the first frame never waits for it.
- `start()` sequence: interpreter ready → `engine.configure(paths, platform="android", wrapping_key, build_config)` → migrations (`alembic upgrade head`, fast path when already at head) → worker start → API start with fresh credentials (§2.1) → emits `Ready(port, token, serverKey)`.
- Device key lost (SEC-11): if `wrapping.bin` exists but the AndroidKeystore key is gone, replaced, or the file is corrupt, `KeystoreKeyWrapping` throws `DeviceKeyLostException` (it never generates a new key next to an existing `wrapping.bin`). The engine enters `Degraded(KEY_LOST)` without retrying, and the shell shows "Restablecer este teléfono": `DeviceReset` deletes the wrapped key, the Keystore key, `noBackupFilesDir/bento`, `filesDir/bento` and the caches, then the app restarts into onboarding (link again or use the recovery kit). `wrapping.bin` is `fsync`ed before the rename that publishes it.
- When the last holder is released, the engine waits 60 s, then asks the worker to finish the current job step, disconnects Telethon, and stops the loops. The interpreter itself stays loaded until the OS kills the process.
- Crash isolation: an uncaught Python exception in a loop restarts that loop with backoff (1, 5, 30 s) and records a redacted diagnostic; three crashes in 5 min surface an attention item. Python stdout/stderr go to a redacted rotating log in `noBackupFilesDir/logs`, never to logcat in release builds.
- Kotlin reads engine state through a `StateFlow<EngineState>` (`Starting`, `Ready(port, token, serverKey, mode)`, `Degraded(reason)`, `Stopped`). UI repositories suspend on `Ready` only for network calls; cached UI state renders before (§8).

## 4. Python package on Android

- Chaquopy Gradle plugin builds the interpreter and pip dependencies per ABI. The Python source set points at `apps/api/src` (no copy); a Gradle task excludes tests, `__pycache__`, desktop-only modules (`interfaces/desktop/updater*`, `adapters/media/ffmpeg*`, watchdog watcher) via an explicit include list kept next to the build file.
- Dependency profile `android` in `apps/api/pyproject.toml` (optional extra): `fastapi`, `pydantic`, `pydantic-settings`, `sqlalchemy`, `alembic`, `spake2`, `segno`, `telethon`, `cryptg`, `uvicorn` (**without** `[standard]`: no uvloop/httptools/watchfiles), `websockets`, `python-multipart`, `pillow`; `cryptography` is pinned for Android in the base dependencies (`sys_platform == 'android'` marker). Not on Android: `watchdog`, `onnxruntime`, `rapidocr`, `pypdfium2`, `pyinstaller`, ffmpeg.
- **Python 3.13.** The Chaquopy repository has Android builds of `cryptography`, `cffi` and `greenlet` only up to cp313, and PyPI has none; moving to 3.14 means cross-building them too.
- SQLite: Python's `sqlite3` with FTS5 (Chaquopy 17.1+). `sqlite-vec` is not loaded on Android.

### 4.1 Wheels and toolchain

- Versions (AGP, Kotlin, Gradle, Chaquopy, Compose BOM) live in `apps/android/gradle/libs.versions.toml` and the Gradle wrapper; JDK 17 (AGP does not run on newer JDKs); compileSdk 37 (minor 2), targetSdk 36, minSdk 29.
- `python-wheels/requirements-android.txt` is generated from the backend's `android` extra (`generate_requirements.py`: `uv export --extra android --no-dev --no-emit-project`, Android markers, a short list of overrides for packages with no cp313 Android build of the locked version) and checked by `:core:engine:checkPythonRequirements`.
- Chaquopy 17 installs `--only-binary` and refuses sdists. `pydantic-core` and `cryptg` are cross-compiled with maturin against Chaquopy's `libpython3.13.so` (`build_rust_wheel.sh`; `fix_ext_suffix.py` renames the extension to the interpreter's `EXT_SUFFIX`), Pillow is cross-built (`build_pillow.sh`, security fixes the Chaquopy build lacks), and the pure sdist-only `pyaes`/`hkdf` are prebuilt. `build_all.sh` writes them to `python-wheels/dist` (git-ignored), which Gradle passes to Chaquopy pip with `--find-links`. `cryptography`, `cffi` and `greenlet` come from the Chaquopy repository.
- `cryptg` is **mandatory**: without it Telethon falls back to pure-Python AES (~0.4 MB/s), because its libssl lookup does not find Chaquopy's renamed `libssl_python.so`.
- `cryptography` is 42.0.8 on Android (newest Chaquopy build); every API Bento uses exists in 42. Building a current version is issue #98.
- Chaquopy needs `ndk.abiFilters` and refuses AGP ABI splits, and it puts per-ABI Python assets in the base module, so each release APK (arm64-v8a, universal) is its own build with `-PbentoAbis` (`dev/android-release.md`).
- The process that runs the engine must stay un-frozen while it works: the engine runs inside a bound/started service (`EngineService`) whenever any holder is active. Android's cached-app freezer otherwise stalls loopback requests mid-call.
- Python PSS budget for the idle engine: **160 MB** (measured ~152 MB on the emulator). Engine imports are lazy: `interfaces/android/engine.py` imports no FastAPI, uvicorn, alembic or Telethon until `start_api`/`start_worker`, `migrate` checks the head without alembic, and production builds skip OpenAPI.

### 4.2 Rust runtime (`-PbentoEngine=rust`)

- Engine: `apps/engine/crates/bento-ffi`, a `cdylib` (`libbento_ffi.so`) built per ABI of `bentoAbis` with cargo-ndk
  4.1.2 (release profile: thin LTO, `panic = abort`, stripped; API 26; NDK `ndkEngine` in `libs.versions.toml`;
  arm64-v8a ~25 MB). It links only libc/libm/libdl; HEIC is decoded through the `MediaTools` bridge and PDFium is not
  bundled. Migrations are embedded in the binary, so there are no migration assets and `migrationsDir` is ignored.
- Kotlin calls it through the uniffi 0.33 bindings (package `dev.bento.engine.ffi`, generated at build time, never
  checked in) on JNA (`net.java.dev.jna:jna` AAR, which carries `libjnidispatch.so` per ABI). The bridges are the
  `bento-ffi` foreign traits; failures cross as typed `EngineException`s instead of Python exceptions.
- Runtime selection: `:core:engine` compiles `src/main/kotlin` plus exactly one of `src/python/kotlin`
  (`ChaquopyEngineRuntime`) or `src/rust/kotlin` (`RustEngineRuntime`, the Rust bridge adapters). Both define
  `dev.bento.engine.di.EngineRuntimeFactory` (same FQN); `EngineModule` binds `EngineRuntime` through it and checks
  `EngineRuntimeFactory.KIND == BuildConfig.ENGINE_KIND` (`"python"` or `"rust"`). `EngineHost` copies migration
  assets only for `python`. JVM tests of the Rust runtime live in `src/testRust/kotlin` (rust builds only).
- Gradle (`core/engine/build.gradle.kts`): with `rust` the Chaquopy plugin is not applied (it is applied
  conditionally, after the Android plugin) and the Python source sync, pip wheels and migration assets are not
  configured. `buildRustEngineJniLibs` and `generateRustEngineBindings` run `scripts/build-android-engine.sh` (also
  usable alone for CI or debugging) and feed every variant through `variant.sources.jniLibs` / `variant.sources.kotlin`
  `addGeneratedSourceDirectory`. Their inputs are the engine crates, `contracts/`, `Cargo.toml` and `Cargo.lock`, so
  Gradle skips them when the engine did not change; cargo does the incremental work otherwise. The bindings come from
  the host debug library (release `.so` files are stripped of uniffi metadata). `bentoCargoJobs` sets
  `CARGO_BUILD_JOBS`; `CARGO_TARGET_DIR` is honoured.
- R8: `core/engine/consumer-rules.pro` keeps JNA (`com.sun.jna.**` and subclasses of its types) and
  `dev.bento.engine.ffi.**`, which JNA reaches by reflection.
- Build requirements: a stable Rust toolchain, `rustup target add aarch64-linux-android x86_64-linux-android`,
  `cargo install cargo-ndk --version 4.1.2 --locked`, and the `ndkEngine` NDK (`sdkmanager "ndk;<version>"`).

```sh
cd apps/android
./gradlew :app:assembleDebug -PbentoEngine=rust -PbentoCargoJobs=2               # x86_64 (bentoAbis default)
./gradlew :app:assembleRelease -PbentoEngine=rust -PbentoAbis=arm64-v8a,x86_64
../../scripts/build-android-engine.sh --abis arm64-v8a --jni-libs /tmp/jni --bindings /tmp/kt  # no Gradle
```

## 5. Platform adapters (Python) and host bridges (Kotlin)

Every Android capability enters the backend through an existing or new **port**, implemented by a Python adapter under `adapters/android/` that calls a Kotlin bridge through Chaquopy's `java` module. Only `adapters/android/*` and `interfaces/android/*` may import `java`/Chaquopy; they are wired only when `BENTO_PLATFORM=android` (`infrastructure/services.py`). Python tests replace bridges with fakes; nothing else in the backend knows it runs on Android.

| Port (Python) | Adapter `adapters/android/…` | Kotlin bridge `core/engine/bridge/…` | Behavior |
|---|---|---|---|
| Device wrapping key (configure arg) | — | `KeyWrapping` | AndroidKeystore AES-256-GCM key `bento.wrapping.v1` (StrongBox when present, else TEE; not user-auth-bound) wraps a random 32-byte `BENTO_DEVICE_WRAPPING_KEY` stored in `noBackupFilesDir/bento/secure/wrapping.bin`. Unwrapped bytes are passed to `engine.configure` in memory, never in env vars or files. Backend `WrappedFileKeyStore` is unchanged. |
| `ThumbnailerPort` / media metadata ports (`ports/media.py`) | `media_tools.py` | `MediaTools` | Image thumbnails and previews via `ImageDecoder` (HEIC/AVIF/DNG/animated), video poster frames and duration via `MediaMetadataRetriever`, PDF page thumbnails and page count via `PdfRenderer`, EXIF via `ExifInterface`. Returns JPEG/WebP bytes at requested sizes. Pillow remains the fallback for formats the system cannot decode. |
| `OcrPort` (`ports/providers.py`) | `ocr_mlkit.py` | `Ocr` | ML Kit Text Recognition v2, **bundled** Latin model (on-device, no network, no Play services dependency). Same result shape as RapidOCR (text, lines, language). Only `origin=device` assets (enforced by the existing service). |
| Embeddings | disabled provider | — | Off on Android; peers' `asset_index.embedding` is stored, not indexed. |
| `FolderWatcherPort`, scanner, `BackupSuggestionsPort` (`ports/backup.py`) | `media_store.py` | `MediaStoreSource` | Backup sources of kind `media_store` (bucket id). Scans with `MediaStore` queries (id, generation, size, date taken, mime, relative path, `IS_PENDING`/`IS_TRASHED` excluded), observes with `ContentObserver` while the engine runs, and opens content via `ContentResolver.openFileDescriptor(uri, "r")` → detached fd → `os.fdopen` for streaming hash/copy (no temp copy). `setRequireOriginal` when location permission is granted. Suggestions = buckets with counts and `size_bytes`. Incremental scans use `media_changes` (§5.1); deletions are found on full reconcile only. |
| `DeviceConditionsPort` (new, `ports/device.py`) | `conditions.py` | `DeviceConditions` | `{online, metered, unmetered_wifi, charging, battery_pct, power_save, data_saver, storage_free_bytes, thermal}` as a snapshot + change callbacks. The storage pipeline and indexing scheduler read it to apply Wi-Fi/charging/battery/thermal rules (§6). |
| `NotifierPort` (new, `ports/device.py`) | `notifier.py` | `Notifier` | The backend raises semantic events (`transfer_progress`, `attention`, `pairing_request`, `new_device`); Kotlin owns channels, text (Android strings), coalescing, and the ongoing progress notification. No user strings cross the bridge. |
| `ContentImportsPort` (new, `ports/device.py`) | `content_imports.py` | `ContentImports` | Kotlin opens a content URI, detaches the fd, and registers it under a one-time handle; Python adopts and closes it (`api/android-endpoints.md` §4). |
| Content import from share/SAF (small items) | — (HTTP) | — | Kotlin streams the content URI to `POST /api/assets/upload` (multipart, chunked) or, for large items, uses `POST /api/android/imports` with an fd handle (§`api/android-endpoints.md`). |

### 5.1 Bridge signatures (binding)

- Application id `dev.bento.app`; Kotlin root package `dev.bento`; bridges live in `dev.bento.engine.bridge`.
- Kotlin passes bridge **instances** in `configure(config)["bridges"]` (keys below); Python never looks classes up by name, so tests inject plain Python fakes with the same methods.
- Arguments are primitives/strings; structured results are **JSON strings** (snake_case keys). Failures throw `dev.bento.engine.bridge.BridgeException(code: String, message: String)`; adapters map `code` to typed Python errors (`unsupported`, `not_found`, `permission_denied`, `io`, `cancelled`).
- `source` arguments are an absolute path or `fd:<n>` (a file descriptor owned by the caller).
- Kotlin → Python notifications go through `bento.interfaces.android.engine.on_event(kind: str, payload_json: str)` (thread-safe, non-blocking; kinds `media_changed`, `conditions`, `access_changed`, `low_memory`). A `media_changed` event reaches the watched sources' scan debouncer (0.5 s for MediaStore paths) and wakes the worker; the housekeeping loop then sleeps only until the debounced scan is due and wakes the job loop once it is queued, so a new camera photo is scanned about 0.5 s after MediaStore reports it (photo-backup P2).

| Key | Kotlin interface | Methods |
|---|---|---|
| `media_tools` | `MediaTools` | `thumbnail(source, output, maxSide: Int, quality: Int, format: String /* jpeg\|webp */): String` → `{width,height}`; `videoFrame(source, output, maxSide: Int, quality: Int, atMs: Long): String` → `{width,height,duration_ms}`; `pdfPage(source, output, page: Int, maxSide: Int): String` → `{width,height,page_count}`; `metadata(source, mime: String): String` → `{width,height,duration_ms,taken_at,orientation,exif:{make,model,lens,f_number,exposure_time,iso,focal_length,gps:{lat,lon}?}}` |
| `ocr` | `Ocr` | `available(): Boolean`; `recognize(source, maxSide: Int): String` → `{text, language, lines:[{text, box:[x,y,w,h], confidence}]}` |
| `media_store` | `MediaStoreSource` | `access(): String` → `{full, partial, location}`; `buckets(): String` → `[{bucket_id, name, relative_path, count, video_count, size_bytes}]`; `scan(bucketId: String, afterMediaId: Long, limit: Int): String` → `{items:[MediaItem], next_after: Long?}`; `changes(sinceGeneration: Long, limit: Int): String` → `{items:[MediaItem], max_generation}`; `media_changes(since_generation: Long): String` → `{generation, volume_version, items:[MediaItem], deleted_ids: []}` (wraps `changes`; pages ≤ 500 items, never split mid-generation; `deleted_ids` always empty, deletions only on full reconcile; a `volume_version` change ⇒ full rescan); `exists(mediaIds: String /* JSON list */): String` → JSON list of ids still present; `openFd(uri: String, requireOriginal: Boolean): Int` (detached; Python closes). `MediaItem = {media_id, uri, bucket_id, display_name, mime_type, size_bytes, date_taken_ms, date_modified_s, generation, width, height, duration_ms, relative_path}` |
| `conditions` | `DeviceConditions` | `snapshot(): String` → `DeviceConditions` JSON (`api/android-endpoints.md` §2); `time_zone_id(): String` → IANA zone id (`TimeZone.getDefault().id`) |
| `notifier` | `Notifier` | `emit(event: String, payloadJson: String)` (events of `api/android-endpoints.md` §7) |
| `content_imports` | `ContentImports` | `describe(handle: Long): String` → `{display_name, mime_type, size_bytes?}`; `adopt(handle: Long): Int` (one-time detached fd) |

Bridge rules: calls are coarse (one call per file, never per byte); bridges never hold Python objects; exceptions map to typed Python errors; every bridge has a Kotlin interface + fake for JVM tests.

## 6. Background execution

| Trigger | Mechanism | Budget | Work |
|---|---|---|---|
| App visible | engine `ui` holder | unlimited | everything, real-time Telethon updates |
| New media in enabled buckets | WorkManager `OneTimeWorkRequest` with content-URI triggers (re-armed after each run), expedited when quota allows | ~10 min per run | scan → ingest (local-first) → upload by policy |
| Periodic | WorkManager periodic 1 h (flex 15 min), constraints: network connected, battery not low | ~10 min | sync pull/flush, inbox import, small uploads, reconcile (every 12 h) |
| Initial backup, share-to-Bento copies, user-started downloads/uploads > 50 MB, "Respaldar ahora" | **User-initiated data transfer job** (`JobInfo.Builder.setUserInitiated`, Android 14+) with its required notification; `dataSync` foreground service on Android ≤ 13 | system-managed, survives app close | bulk transfer |
| OCR backlog | WorkManager with `requiresCharging` + `requiresDeviceIdle` (default), batch of 20 | ~10 min | `ocr` jobs |
| Network regained | WorkManager network constraint on the periodic and pending work | — | resume |

- A run = acquire `work:<name>` holder → `engine.run_worker_until(deadline, kinds)` (§api) → release. The worker drains eligible jobs, stops at the deadline at a safe step boundary (uploads resume at part granularity via `upload_sessions`), and returns `{remaining, next_eligible_at}`; Kotlin re-enqueues accordingly.
- A user-initiated transfer runs until the backlog is empty, in 5-minute `run_worker_until` slices. When a slice ends idle (a part in retry backoff, uploads waiting on ingestion) or held back by conditions (Wi-Fi, charging, heat), the job waits inside itself (≤ 5 min per wait) and runs again; it keeps its execution and network with the screen off, in Doze and under Battery Saver, where WorkManager runs are deferred for hours. After 30 min without finishing a job, or 6 h in total, it calls `jobFinished(params, true)` and JobScheduler runs the same user-initiated job again (linear 1 min backoff). Only a drained backlog or `Pausar` ends it for good.
- Never request battery-optimization exemption. OEM killers are handled by the stall card (`product/android.md` §11).
- Foreground service types declared: `dataSync` (≤ 13 path) and `shortService` is not used. Android 15's `dataSync` time limit is handled by preferring UIDT on 14+.
- Realtime sync freshness: foreground realtime; background ≤ 1 h; after a local change made in the UI, an expedited flush within seconds. No push notifications (Telegram pushes need an FCM project and do not fire for muted channels).

## 7. Capability profile on Android

| Capability | Android |
|---|---|
| Storage backends | `telegram`, `local`; `fake` only in debug builds |
| Pairing | relay (host and guest) and Sync-channel fallback |
| OCR | ML Kit bundled Latin; default on, charging + idle only |
| Document text without OCR (`text_extract`) | plain text files only (≤ 4 MiB read, stops at `check_safe_boundary()` like other bounded work; not in the deferred `indexing` class because it is cheap and renders nothing). PDF text layers are not read on Android (no pypdfium2): PDFs there are indexed by OCR as before, or by the text a desktop publishes |
| Search by meaning | off (no model on phone); FTS/name/metadata/OCR text work, including OCR text synced from desktops |
| Inbox import, Telegram import, share via Telegram | yes |
| Folder backup | MediaStore buckets only (no arbitrary filesystem paths); SAF folder upload as a one-shot import |
| Updates | signed manifest → verified APK → system installer (`PackageInstaller`) (`dev/android-release.md`) |

## 8. UI data layer

- `core/api`: OkHttp client bound to the engine port + token; DTOs **generated** from the backend OpenAPI schema (`kotlinx.serialization`), never hand-written (no DTO duplication). A Gradle check fails when the checked-in OpenAPI snapshot is stale versus `create_app().openapi()` (exported by a backend script).
- `core/data`: repositories expose `Flow`/`PagingData`. Paging 3 with keyset cursors for timeline, drive items, search. Mutations are optimistic with rollback and `Deshacer`.
- **UI cache (instant start):** each top-level destination persists its first screen (≤ 300 items of DTOs) as a small file in `filesDir/ui-cache/` after every successful load; on cold start it renders immediately and is replaced by the live page (stable keys, no flicker). This is a view cache, not a second catalog; it is invalidated on vault change, sign-out, or schema version change.
- **Events:** one SSE/streaming connection to the existing jobs/events stream drives invalidation (`api/jobs-events-contract.md`); no polling while connected.
- **Images:** Coil 3 with a custom fetcher hitting `/assets/{id}/thumbnail?size=` and `/preview`, memory cache sized to 20 % of the app heap, disk cache in `cacheDir`. Viewer uses subsampling (Telephoto) for originals.
- **Video:** Media3 ExoPlayer with an `OkHttpDataSource` over the loopback API (Range).
- DI: Hilt. Navigation: Navigation 3 (adaptive list-detail scenes). Settings UI state that is purely local (theme, last sort, recent searches) lives in DataStore; everything else comes from the backend.

## 9. Links and intents

- `bento://join?v=1&c=…` custom scheme and **verified App Links** for `https://<site>/join` (fragment `#v=1&c=…`). `apps/site` publishes `/.well-known/assetlinks.json` with the release and upload signing certificate fingerprints. The backend's pairing `link`/QR payload switches to the https form when `site_url` is configured (desktop deep link handling already accepts both; the web `pairingCode.ts` parser already does).
- Links are untrusted input (SEC-05/SEC-10): any app can claim `bento://` and any page can fire it. `DeepLinks` never throws (malformed `%` escapes drop the parameter, links over 2048 characters are ignored), accepts `/join` and `/join/`, and a code only prefills the join screen (the person confirms, and the host confirms the SAS). Release builds fail (`:app:verifyReleaseSiteHost`, wired to `packageRelease`/`bundleRelease`) unless `-PbentoSiteHost=<production host>` and `-PbentoSiteUrl=https://<that host>` are set; debug keeps the `bento.example` default.
- `MainActivity` is `singleTask` with `taskAffinity=""` (and `ShareActivity` keeps `taskAffinity=""`), so no other app can declare Bento's affinity to inject activities into its task (SEC-13).
- Screen links are Bento-only (SEC-03): `MainActivity` is exported, so the `dev.bento.open` extra (notification targets
  such as Add device, a pairing approval, device review or recovery) and the `dev.bento.action.ADD_DEVICE` shortcut
  action are honored only with this process's random token (`OpenTargets.EXTRA_TOKEN`, compared in constant time).
  Only the non-exported `OpenTargetActivity` trampoline adds it: notification PendingIntents and the Añadir dispositivo
  static shortcut target the trampoline, which forwards to `MainActivity`. A token from an earlier process never
  matches, so a stale or forged intent simply brings the app to the front. Harmless public entry points stay open to
  any caller: the Buscar shortcut (`dev.bento.action.SEARCH`), the Quick Settings tile long-press (Ajustes › Respaldo)
  and `bento://join` / App Links (SEC-05).
- The share sheet (`ShareActivity`, exported for `ACTION_SEND`/`SEND_MULTIPLE`/`VIEW`) sits behind the same
  `AppLockGate` as `MainActivity`: with the app lock on, the lock screen shows before any folder name renders or
  anything is saved. The lock state (`AppLockState`) is a singleton, so unlocking either activity unlocks both.
- `bento-recovery:<code>` scanned in-app only.
- Share targets (`ACTION_SEND`/`SEND_MULTIPLE`, `*/*`), Direct Share via `ShortcutManagerCompat` sharing shortcuts, launcher shortcuts, `ACTION_VIEW` for opening a file "with Bento" (imports it).
- `tg://login?token=` (opening the Telegram app for login-token confirmation) from `Continuar con Telegram` when a Telegram app is installed; phone-number login is always available.

## 10. Storage layout and data safety

```txt
noBackupFilesDir/
  bento/                        backend data_dir
    db/bento.sqlite3 (+wal)     catalog, jobs, sync state
    secure/*.bin                WrappedFileKeyStore + wrapping.bin (Keystore-wrapped)
    blobs/                      local originals (until uploaded), thumbnails and previews
    cache/blobs/                cached originals (LRU, pinnable)
  logs/                         redacted rotating logs
  migrations/<install stamp>/   alembic files copied from APK assets once per install
filesDir/bento/
  ui-cache/                     first screen per destination (§8)
cacheDir/                       Coil disk cache, temp files (tmp/), decrypted share/open copies (share/, pruned after 1 h)
```

- `android:allowBackup="false"` and `dataExtractionRules` excluding everything from cloud backup **and** device-to-device transfer: a restored copy would clone the device identity and Telegram session. A new phone joins by pairing.
- Decrypted temporary files for share/"Abrir con" are exposed only through a `FileProvider` with per-URI read grants and deleted after use.
- Release builds: no `debuggable`, R8 full mode, logs redacted, `fake` backend and dev endpoints compiled out (`BENTO_ENVIRONMENT=production`).
- Network security config: cleartext allowed only for `127.0.0.1`; relay over `wss`.

## 11. Build, modules, CI

```txt
apps/android/
  settings.gradle.kts, gradle/libs.versions.toml (version catalog, all versions pinned)
  build-logic/              convention plugins (android application/library/compose, hilt, openapi), OpenAPI → Kotlin generator
  python-wheels/            locally built Android wheels (build_all.sh) and the generated requirements-android.txt
  scripts/                  design-system generators (tokens, Lucide icons) and their drift check
  app/                      Application, MainActivity, ShareActivity, navigation, DI, manifest
  core/engine/              BentoEngine, bridges; src/python (Chaquopy runtime, python include list) or src/rust
                            (bento-ffi runtime, uniffi bindings + cargo-ndk tasks), chosen by -PbentoEngine
  core/api/                 OkHttp client, generated DTOs, SSE, Coil fetcher, Media3 data source
  core/data/                repositories, paging sources, UI cache
  core/designsystem/        theme (generated tokens), typography, icons (generated), primitives
  core/trust/               shared trust-flow pieces: vault/pairing/login repositories, start gate, setup scaffold,
                            secure-window and tapjacking guards, QR scanner, screen slots the app fills
  core/strings/             string resources es/en (the Android dictionary)
  core/background/          WorkManager workers, UIDT/FGS, notifications, QS tile
  core/testing/             fakes for engine/bridges/api
  core/update/              in-app updater (signed manifest, APK verification, PackageInstaller)
  feature/{onboarding,pairing,recovery,photos,viewer,files,search,collections,share,activity,settings,devices}/
  smoke/                    separate-process instrumentation: SIGKILL during upload, cold-start smoke
  baselineprofile/, benchmark/   Baseline Profile generator, Macrobenchmarks (dev/android-performance.md)
```

- Module graph rule: **feature modules depend only on `core/*` modules; the `app` module wires features together.**
  A piece two features need (UI component, repository, state, small helper) moves to the `core` module it belongs to
  (`core/data` for repositories, API outcomes (`attempt`/`Outcome`) and local stores; `core/trust` for the trust flows;
  `core/designsystem` for generic UI). When one feature shows another feature's screen inside its own flow (a new
  recovery kit at the end of onboarding or a device removal, the recovery code or Telegram sign-in while joining), it
  takes a slot (`RecoveryKitSlot`, `RecoveryEntrySlot`, `TelegramSignInSlot` in `core/trust`) and `app/navigation`
  passes the owning feature's screen. Navigation between destinations stays callbacks to `Navigator`. A feature that
  needs data owned by another feature reads it through a port in `core` bound by the owner (`OfflinePins`).
- Edges still open, each waiting on a split of a large screen file that imports the shared piece: `viewer` and
  `collections` → `photos` (media sheet, actions, image loader; `ViewerScreen.kt`), `search` and `share` → `files`
  (folder picker, destinations, image loader; `SearchScreen.kt`, `FilesScreen.kt`), `activity` → `settings`
  (`SettingsPage`, shared with `SettingsScreen.kt`) and `settings` → `recovery` (only the `findActivity` forwarder
  `SettingsScreen.kt` imports). Do not add new ones.
- Gradle Kotlin DSL with a version catalog; compileSdk 37 (minor 2), targetSdk 36, minSdk 29.
- CI (`dev/ci.md`): `android.yml` runs lint, detekt/ktlint, JVM unit and Roborazzi tests, the OpenAPI and generator drift checks and unsigned debug/release/androidTest builds for both ABIs; `android-journeys.yml` runs the emulator journeys (API 35) on pushes to `main`. Benchmarks run locally (`dev/android-performance.md`). Release APKs are built unsigned in Actions or locally and signed on a maintainer's machine (`dev/android-release.md`); signing keys never go into Actions.
- `ci.yml`'s `Android` job builds the Python engine; a manual run with `android-engine=rust` builds the Rust one
  (`dev/ci.md`). Locally, `scripts/local-ci.sh --android-engine rust` does the same for every Android component.
- Backend CI runs `tests/unit/android` (adapters with fake bridges, run everywhere) and `tests/api/android`.

## 12. Alternative considered

A Kotlin core with TDLib for MTProto and the protocol reimplemented from `telegram-first.md` was the fallback if
embedding the Python backend had failed its feasibility gate (it passed). It would need conformance vectors exported
from the Python implementation and the multi-process e2e suite with a desktop peer, at an estimated 3-4× the effort,
and an owner decision plus an update to this document first.
