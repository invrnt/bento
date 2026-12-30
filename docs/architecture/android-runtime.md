# Android Runtime Architecture

Status: binding for the Android app. Product contract: `product/android.md`. Protocol: `architecture/telegram-first.md` (unchanged; Android is one more device).

## 1. Decision

**Native Kotlin + Jetpack Compose UI on top of the Bento engine, embedded in the app process as a native library.** The phone runs the same Rust engine as the desktop sidecar (`apps/engine`, through `crates/bento-ffi`: uniffi Kotlin bindings over JNA, §4): the same domain, sync engine, crypto, pairing, MTProto transport, SQLite schema, and migrations. Kotlin owns everything the user touches and everything that is an Android system API; the engine owns everything that is Bento. Earlier builds embedded a Python backend with Chaquopy; that runtime is gone.

Why:

- The Telegram-first protocol (epochs, floors, edited-message rules, grant authentication, HLC bounds, snapshot digests) is a security contract with hundreds of hardened rules and 800+ tests. A second implementation would drift; the repo has one backend (`AGENTS.md`).
- Kotlin + Compose (not React Native, Capacitor, or a WebView of `apps/web`) is the only way to hit the product bar: 120 Hz grids of 100k items, shared-element viewer transitions, predictive back, system photo picker, share targets, WorkManager/user-initiated jobs, MediaStore, Keystore, TalkBack-grade semantics.
- The UI talks to the backend through the **existing HTTP contract** on loopback, so `api/*.md` stays the single API and the desktop's request guard and token model are reused.

Rejected: React Native/Capacitor (the deferred note in `product/telegram-first-experience.md`; UX ceiling, still needs a native core), WebView of `apps/web` (desktop-shaped UI), Kotlin rewrite of the core with TDLib (drift, duplicate security surface; §12).

## 2. Process topology

```txt
Android app process (single process, com.<org>.bento)
├─ Kotlin UI — MainActivity (Compose), ShareActivity (translucent), QS tile, shortcuts
│   └─ core/data repositories ──HTTP/SSE──┐
├─ BentoEngine (Kotlin) — owns the embedded engine lifecycle
│   └─ libbento_ffi.so (Rust, uniffi + JNA) │
│       ├─ API: axum ◄─────────────────────┘  127.0.0.1:<ephemeral>, bearer token
│       ├─ Worker: job loop (a task of the same tokio runtime)
│       └─ MTProto clients (API + worker, one session)
├─ Host bridges (Kotlin objects called from the engine as uniffi foreign traits)
│   KeyWrapping · MediaTools · Ocr · MediaStoreSource · DeviceConditions · Notifier
└─ Background: WorkManager workers, user-initiated data transfer jobs (14+), dataSync FGS (≤ 13)
```

- One process. No `:remote` processes (the engine and SQLite must be single-owner).
- API and worker are tasks of one small tokio runtime (2 threads) owned by `bento-ffi`, the same code paths as the desktop's single `bento-sidecar` process. Each opens its own MTProto client from the shared session (`telegram-first.md` § Process Topology).
- The API binds `127.0.0.1` on an ephemeral port (`bind_loopback_listener`). Every request needs `Authorization: Bearer <token>`; the request guard also checks `Host`. Other apps on the phone can reach loopback ports; without the token they get `401`. A semaphore caps concurrent requests at 64 (more get `503`) so they cannot flood it. Unix domain sockets are not used.

### 2.1 Per-start credentials and server proof (SEC-01)

Another app can bind a loopback port the moment Bento's listener frees it (idle stop, API crash, stall restart) and receive whatever the client sends there. So the client never trusts a port by itself:

- **Credentials per API start.** Kotlin generates a fresh `ApiCredentials(token, serverKey)` (two independent 32-byte `SecureRandom` values, base64url) for every `start_api(api_token, server_key)` call: engine start, restart after the idle stop, and stall or identity-failure restarts. `configure` no longer takes a token. New credentials replace a running server (new port); the same ones return its port. A token therefore dies with the server that accepted it: one captured by a squatter is useless against the next start. Both values are registered for redaction on both sides and never leave memory.
- **One snapshot.** `EngineState.Ready(port, token, serverKey, mode)` changes as a whole. `LoopbackAuthInterceptor` reads one snapshot per request and attaches the token only when the request URL is `http://127.0.0.1:<that port>`; a request built for an older port goes out without it.
- **Leave Ready first.** `stopNow` sets `Stopped` before `runtime.stop()` closes the listener; `reportStall` sets `Degraded(STALLED)` before probing. No request is sent to a port that is closing or being checked.
- **Server proof.** Each request carries `X-Bento-Nonce` (16 random bytes); the engine's `ServerProofMiddleware` (outermost axum layer, so 401s are signed too) answers `X-Bento-Proof = base64url(HMAC-SHA256(serverKey, "bento-server-proof-v1|<port>|<nonce>"))`. The key never crosses the socket and the port is bound into the MAC, so neither a squatter nor a relay to the real API's new port can forge it. A missing or wrong proof: the interceptor closes the response unread, throws `UnverifiedServerException`, and `BentoEngine.reportUnverifiedServer(port)` leaves Ready at once and restarts the API with new credentials. Both sides share a test vector (`ApiClientTest`, `bento-ffi/src/server_proof.rs`).
- Residual: the first request to a squatted port still carries the (by then dead) token and its body; the proof check stops everything after it. The listener is only freed by a stop or a crash, and the client leaves Ready before a stop.

## 3. Engine lifecycle

`BentoEngine` is an application-scoped singleton with reference-counted **holders**:

| Holder | Acquired by | Engine mode |
|---|---|---|
| `ui` | `MainActivity`/`ShareActivity` started | API + worker (full) |
| `work:<name>` | a WorkManager worker or UIDT job running | worker; API started lazily only if a bridge-facing endpoint is needed |
| `transfer` | an active user-initiated transfer | worker |

- `Application.onCreate` warms the engine up on a background thread immediately (`warm_up()` loads `libbento_ffi.so`, compiles the redaction patterns and starts the runtime); the first frame never waits for it.
- `start()` sequence: engine warm → `configure(config, wrapping_key, bridges)` → migrations (embedded in the library; fast path when already at head) → worker start → API start with fresh credentials (§2.1) → emits `Ready(port, token, serverKey)`.
- Device key lost (SEC-11): if `wrapping.bin` exists but the AndroidKeystore key is gone, replaced, or the file is corrupt, `KeystoreKeyWrapping` throws `DeviceKeyLostException` (it never generates a new key next to an existing `wrapping.bin`). The engine enters `Degraded(KEY_LOST)` without retrying, and the shell shows "Restablecer este teléfono": `DeviceReset` deletes the wrapped key, the Keystore key, `noBackupFilesDir/bento`, `filesDir/bento` and the caches, then the app restarts into onboarding (link again or use the recovery kit). `wrapping.bin` is `fsync`ed before the rename that publishes it.
- When the last holder is released, the engine waits 60 s, then asks the worker to finish the current job step, disconnects Telegram, and stops the API and worker tasks. The library stays loaded until the OS kills the process.
- Crash isolation: a failed or panicking worker loop restarts with backoff (1, 5, 30 s) and records a redacted diagnostic (`last_error`); three crashes in 5 min surface an attention item. Engine logs go to a redacted rotating log in `noBackupFilesDir/logs`, and to logcat only in debug builds.
- Kotlin reads engine state through a `StateFlow<EngineState>` (`Starting`, `Ready(port, token, serverKey, mode)`, `Degraded(reason)`, `Stopped`). UI repositories suspend on `Ready` only for network calls; cached UI state renders before (§8).

## 4. The engine on Android

- Engine: `apps/engine/crates/bento-ffi`, a `cdylib` (`libbento_ffi.so`) built per ABI of `bentoAbis` with cargo-ndk
  4.1.2 (release profile: thin LTO, `panic = abort`, stripped; API 26; NDK `ndk` in `libs.versions.toml`;
  arm64-v8a ~25 MB). It links only libc/libm/libdl (plus `liblog` for the debug logcat mirror); HEIC is decoded
  through the `MediaTools` bridge, PDFium is not bundled and `sqlite-vec` is not loaded. Migrations are embedded in the
  binary: there are no migration assets.
- Kotlin calls it through the uniffi 0.33 bindings (package `dev.bento.engine.ffi`, generated at build time, never
  checked in) on JNA (`net.java.dev.jna:jna` AAR, which carries `libjnidispatch.so` per ABI). `RustEngineRuntime`
  implements `EngineRuntime` on the generated functions through the `EngineFfi` seam (JVM tests replace it with a
  fake); `EngineModule` binds it directly. The bridges are the `bento-ffi` foreign traits (`RustBridges.kt` adapts
  the Kotlin `BridgeSet`); failures cross as typed `EngineException`s (`Config`, `State`, `Runtime`), surfaced as
  `EngineCallException`.
- Gradle (`core/engine/build.gradle.kts`): `buildRustEngineJniLibs` and `generateRustEngineBindings` run
  `scripts/build-android-engine.sh` (also usable alone for CI or debugging) and feed every variant through
  `variant.sources.jniLibs` / `variant.sources.kotlin` `addGeneratedSourceDirectory`. Their inputs are the engine
  crates, `contracts/`, `Cargo.toml` and `Cargo.lock`, so Gradle skips them when the engine did not change; cargo does
  the incremental work otherwise. The bindings come from the host debug library (release `.so` files are stripped of
  uniffi metadata), which the JVM unit tests also load (`jna.library.path`). `bentoCargoJobs` sets
  `CARGO_BUILD_JOBS`; `CARGO_TARGET_DIR` is honoured.
- R8: `core/engine/consumer-rules.pro` keeps JNA (`com.sun.jna.**` and subclasses of its types) and
  `dev.bento.engine.ffi.**`, which JNA reaches by reflection.
- Versions (AGP, Kotlin, Gradle, NDK, JNA, Compose BOM) live in `apps/android/gradle/libs.versions.toml` and the
  Gradle wrapper; JDK 17 (AGP does not run on newer JDKs); compileSdk 37 (minor 2), targetSdk 36, minSdk 29.
- The process that runs the engine must stay un-frozen while it works: the engine runs inside a bound/started service
  (`EngineService`) whenever any holder is active. Android's cached-app freezer otherwise stalls loopback requests
  mid-call.
- Build requirements: a stable Rust toolchain, `rustup target add aarch64-linux-android x86_64-linux-android`,
  `cargo install cargo-ndk --version 4.1.2 --locked`, and the `ndk` NDK (`sdkmanager "ndk;<version>"`).

```sh
cd apps/android
./gradlew :app:assembleDebug -PbentoCargoJobs=2               # x86_64 (bentoAbis default)
./gradlew :app:assembleRelease -PbentoAbis=arm64-v8a,x86_64
../../scripts/build-android-engine.sh --abis arm64-v8a --jni-libs /tmp/jni --bindings /tmp/kt  # no Gradle
```

## 5. Platform adapters (engine) and host bridges (Kotlin)

Every Android capability enters the engine through an existing or new **port**, implemented by an adapter in `bento_adapters::android` that calls a Kotlin bridge through the `bento-ffi` foreign traits (`engine/bridges.rs`). Only `bento_adapters::android` and `bento-ffi` know about the bridges; they are wired only when the platform is `android` (`bento_infrastructure::services`). Engine tests replace bridges with fakes; nothing else in the engine knows it runs on Android.

| Port | Adapter `bento_adapters::android::…` | Kotlin bridge `core/engine/bridge/…` | Behavior |
|---|---|---|---|
| Device wrapping key (configure arg) | — | `KeyWrapping` | AndroidKeystore AES-256-GCM key `bento.wrapping.v1` (StrongBox when present, else TEE; not user-auth-bound) wraps a random 32-byte `BENTO_DEVICE_WRAPPING_KEY` stored in `noBackupFilesDir/bento/secure/wrapping.bin`. Unwrapped bytes are passed to `engine.configure` in memory, never in env vars or files. Backend `WrappedFileKeyStore` is unchanged. |
| `ThumbnailerPort` / media metadata ports | `media_tools` | `MediaTools` | Image thumbnails and previews via `ImageDecoder` (HEIC/AVIF/DNG/animated), video poster frames and duration via `MediaMetadataRetriever`, PDF page thumbnails and page count via `PdfRenderer`, EXIF via `ExifInterface`. Returns JPEG/WebP bytes at requested sizes. The engine's own decoder remains the fallback for formats the system cannot decode. |
| `VideoTranscoderPort` | `media_tools` | `MediaTools.transcodeVideo` | Video playback copies ([video-playback-copies.md](video-playback-copies.md)) with **Media3 Transformer** (`Media3VideoTranscoder`): hardware H.264 (`DefaultEncoderFactory`, `VideoEncoderSettings` bitrate = spec), `Presentation.createForShortSide(720)` rounded to even sides only when the source is larger, `FrameDropEffect` only when the source is faster than `max_fps`, HDR tone-mapped to SDR (`HDR_MODE_TONE_MAP_HDR_TO_SDR_USING_OPEN_GL`), display rotation kept (Transformer encodes landscape and writes the rotation into the track header), AAC ≤ `max_audio_passthrough` passed through, other audio encoded to AAC at `audio_bitrate` (3–6 channels mixed down to stereo), `InAppMp4Muxer` with streamable output and a `moov`-first rewrite (`Mp4Boxes`) when the `moov` outgrows the space the muxer reserved. The Transformer runs on its own `HandlerThread`; the engine thread blocks until done, failure, or the timeout (then `cancel()`). |
| `OcrPort` | `ocr_mlkit` | `Ocr` | ML Kit Text Recognition v2, Latin model downloaded by Google Play services (on-device; keeps the APK about 17 MB smaller). Unavailable without Play services (§5.2). Same result shape as the desktop OCR addon (text, lines, language). Only `origin=device` assets (enforced by the existing service). |
| Embeddings | `runtime::in_process` (llama.cpp linked through `bento-llama`) | — | Query only, once the person turns search by meaning on (`smart-search.md` §Android): the engine embeds the search text in process; peers' `asset_index.embedding` is indexed when its space is the active one. The supervisor runs in `full` mode only. |
| `FolderWatcherPort`, scanner, `BackupSuggestionsPort` | `media_store` | `MediaStoreSource` | Backup sources of kind `media_store` (bucket id). Scans with `MediaStore` queries (id, generation, size, date taken, mime, relative path, `IS_PENDING`/`IS_TRASHED` excluded), observes with `ContentObserver` while the engine runs, and opens content via `ContentResolver.openFileDescriptor(uri, "r")` → detached fd the engine adopts for streaming hash/copy (no temp copy). `setRequireOriginal` when location permission is granted. Suggestions = buckets with counts and `size_bytes`. Incremental scans use `media_changes` (§5.1); deletions are found on full reconcile only. |
| `DeviceConditionsPort` | `conditions` | `DeviceConditions` | `{online, metered, unmetered_wifi, charging, battery_pct, power_save, data_saver, storage_free_bytes, thermal}` as a snapshot + change callbacks. The storage pipeline and indexing scheduler read it to apply Wi-Fi/charging/battery/thermal rules (§6). |
| `NotifierPort` | `notifier` | `Notifier` | The backend raises semantic events (`transfer_progress`, `attention`, `pairing_request`, `new_device`); Kotlin owns channels, text (Android strings), coalescing, and the ongoing progress notification. No user strings cross the bridge. |
| `ContentImportsPort` | `content_imports` | `ContentImports` | Kotlin opens a content URI, detaches the fd, and registers it under a one-time handle; the engine adopts and closes it (`api/android-endpoints.md` §4). |
| `TakeoutDocumentOpener` (Takeout zips) | `content_imports` | `ContentImports.openDocument` | Google Takeout zips picked with `ACTION_OPEN_DOCUMENT` are import sources named by their `content://` URI. The engine asks for a new detached fd each time it opens a zip (also after a process restart); Kotlin opens only URIs the app holds a persisted read grant for (`api/takeout-import-contract.md`, "Android"). |
| Content import from share/SAF (small items) | — (HTTP) | — | Kotlin streams the content URI to `POST /api/assets/upload` (multipart, chunked) or, for large items, uses `POST /api/android/imports` with an fd handle (§`api/android-endpoints.md`). |

### 5.1 Bridge signatures (binding)

- Application id `dev.bento.app`; Kotlin root package `dev.bento`; bridges live in `dev.bento.engine.bridge`.
- Kotlin passes bridge **instances** to `configure` in the `HostBridges` record (fields below, the Rust twin of `BridgeSet`); the engine never looks classes up by name, so tests inject plain fakes with the same methods.
- Arguments are primitives/strings; structured results are **JSON strings** (snake_case keys). Failures throw `dev.bento.engine.bridge.BridgeException(code: String, message: String)`, which `RustBridges.kt` turns into `HostBridgeException.Failed(code, reason)`; the engine keeps only the code (`unsupported`, `not_found`, `permission_denied`, `io`, `cancelled`, and `transcode_unsupported` from `transcodeVideo`; anything else becomes `io`) and drops the reason, which may hold paths.
- `source` arguments are an absolute path or `fd:<n>` (a file descriptor owned by the caller); `transcodeVideo` takes an absolute path or a MediaStore `content://` URI instead (Media3 opens it).
- Kotlin → engine notifications go through `on_event(kind: String, payload_json: String)` (thread-safe, non-blocking; kinds `media_changed`, `conditions`, `access_changed`, `low_memory`). A `media_changed` event reaches the watched sources' scan debouncer (0.5 s for MediaStore paths) and wakes the worker; the housekeeping loop then sleeps only until the debounced scan is due and wakes the job loop once it is queued, so a new camera photo is scanned about 0.5 s after MediaStore reports it (photo-backup P2).

| Key | Kotlin interface | Methods |
|---|---|---|
| `media_tools` | `MediaTools` | `thumbnail(source, output, maxSide: Int, quality: Int, format: String /* jpeg\|webp */): String` → `{width,height}`; `videoFrame(source, output, maxSide: Int, quality: Int, atMs: Long): String` → `{width,height,duration_ms}`; `pdfPage(source, output, page: Int, maxSide: Int): String` → `{width,height,page_count}`; `metadata(source, mime: String): String` → `{width,height,duration_ms,taken_at,orientation,exif:{make,model,lens,f_number,exposure_time,iso,focal_length,gps:{lat,lon}?}}`; `transcodeVideo(source, output, spec: String /* PlaybackSpec JSON */, timeoutMs: Long): String` → `{width,height,duration_ms,size_bytes}` (blocks; code `transcode_unsupported` when this phone cannot make the copy: no H.264 encoder, a format the system cannot decode, or the encoder fell back from H.264; a timeout cancels the export and fails with `io`) |
| `ocr` | `Ocr` | `available(): Boolean`; `recognize(source, maxSide: Int): String` → `{text, language, lines:[{text, box:[x,y,w,h], confidence}]}` |
| `media_store` | `MediaStoreSource` | `access(): String` → `{full, partial, location}`; `buckets(): String` → `[{bucket_id, name, relative_path, count, video_count, size_bytes}]`; `scan(bucketId: String, afterMediaId: Long, limit: Int): String` → `{items:[MediaItem], next_after: Long?}`; `changes(sinceGeneration: Long, limit: Int): String` → `{items:[MediaItem], max_generation}`; `media_changes(since_generation: Long): String` → `{generation, volume_version, items:[MediaItem], deleted_ids: []}` (wraps `changes`; pages ≤ 500 items, never split mid-generation; `deleted_ids` always empty, deletions only on full reconcile; a `volume_version` change ⇒ full rescan); `exists(mediaIds: String /* JSON list */): String` → JSON list of ids still present; `openFd(uri: String, requireOriginal: Boolean): Int` (detached; the engine closes). `MediaItem = {media_id, uri, bucket_id, display_name, mime_type, size_bytes, date_taken_ms, date_modified_s, generation, width, height, duration_ms, relative_path}` |
| `conditions` | `DeviceConditions` | `snapshot(): String` → `DeviceConditions` JSON (`api/android-endpoints.md` §2); `time_zone_id(): String` → IANA zone id (`TimeZone.getDefault().id`) |
| `notifier` | `Notifier` | `emit(event: String, payloadJson: String)` (events of `api/android-endpoints.md` §7) |
| `content_imports` | `ContentImports` | `describe(handle: Long): String` → `{display_name, mime_type, size_bytes?}`; `adopt(handle: Long): Int` (one-time detached fd); `openDocument(uri: String): Int` (a new detached read-only fd on a `content://` document with a persisted read grant, else `permission_denied`; `not_found` when gone) |

Bridge rules: calls are coarse (one call per file, never per byte); bridges never hold engine objects; exceptions map to typed bridge error codes; every bridge has a Kotlin interface + fake for JVM tests.

### 5.2 Google Play services

Phones without Google Play services (de-Googled ROMs) are supported. `PlayServices` (`core/engine/bridge/PlayServices.kt`, Hilt singleton, `FakePlayServices` in tests) is the only place that asks what it can do: `status()` is `Available`, `Outdated` or `Missing` (also when disabled), and `textRecognition()` tells whether ML Kit's text module is `Ready`, `Pending` (not downloaded yet) or `Unsupported` (a replacement such as microG that cannot provide it).

| Feature | Without usable Play services |
|---|---|
| QR scanner (pairing, recovery kit) | Works: CameraX frames decoded by the bundled ZXing `core` (`QrDecoder`) |
| OCR | `Ocr.available()` is false: `ocr` jobs succeed without text and are not marked as OCR-checked, so a "missing only" reindex picks them up later. The engine keeps that answer until it restarts. Settings › Search shows the switch off, disabled and explained |
| Document scanner | Hidden in Files › New; the launcher shortcut (a manifest shortcut, which cannot be hidden) shows a message and opens the app |
| Phone sign-in wake-ups | A UnifiedPush distributor wakes the phone; without one, requests wait until the app opens or the hourly sync (FCM is only used when Play services is available and the build carries Firebase settings) |

With the module `Pending`, `OcrWorker` requests it and waits up to 60 s before running any job (`Ocr.prepare()`). Jobs never wait for it: they fail at once, within the normal three attempts, because a job saves the asset it read at the start and a long wait inside it would undo what the user did to the photo meanwhile (trash, favourite). Do not add another Play services dependency for something that must work on every phone.

## 6. Background execution

| Trigger | Mechanism | Budget | Work |
|---|---|---|---|
| App visible | engine `ui` holder | unlimited | everything, real-time Telegram updates |
| New media in enabled buckets | WorkManager `OneTimeWorkRequest` with content-URI triggers (re-armed after each run), expedited when quota allows | ~10 min per run | scan → ingest (local-first) → upload by policy |
| Periodic | WorkManager periodic 1 h (flex 15 min), constraints: network connected, battery not low | ~10 min | sync pull/flush, inbox import, small uploads, reconcile (every 12 h) |
| Initial backup, share-to-Bento copies, user-started downloads/uploads > 50 MB, "Respaldar ahora" | **User-initiated data transfer job** (`JobInfo.Builder.setUserInitiated`, Android 14+) with its required notification; `dataSync` foreground service on Android ≤ 13 | system-managed, survives app close | bulk transfer |
| OCR backlog | WorkManager with `requiresCharging` + `requiresDeviceIdle` (default), batch of 20 | ~10 min | `ocr` jobs |
| Video playback copies | `TranscodeWorker`: WorkManager periodic 6 h (flex 1 h, unique `bento-transcode-periodic`, KEEP) plus a one-time run (`bento-transcode`, KEEP) enqueued after every backup run that did work and every drained user-initiated transfer; constraints `requiresCharging` + battery not low + storage not low, **not** device idle (copies are made whenever the phone charges; WorkManager cannot start work at the moment charging begins). The engine's `transcode` job class enforces charging, not hot, battery not low on its own | ~10 min | `video_playback`, `remote_upload` jobs |
| Phone sign-in wake-up | `PhonePush` (`core/background`) registers a push address at app start: the person's UnifiedPush distributor when it needs no choice, else FCM. A wake-up (`{"t":"bento_mailbox"}`, nothing else) enqueues the expedited `PhoneWakeWorker`, which holds `work:phone` and calls `POST /pairing/phone/wake`; a new request becomes the usual `pairing_request` notification | seconds | read the phone mailbox |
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
| OCR | ML Kit Latin through Play services (§5.2); default on, charging + idle only |
| Document text without OCR (`text_extract`) | plain text files only (≤ 4 MiB read, stops at `check_safe_boundary()` like other bounded work; not in the deferred `indexing` class because it is cheap and renders nothing). PDF text layers are not read on Android (no PDFium): PDFs there are indexed by OCR as before, or by the text a desktop publishes |
| Search by meaning | opt-in, query only: the phone downloads the desktops' model and embeds the query; the files' vectors come from a desktop with the feature on. Needs arm64 with dotprod (or x86_64) and ≥ 5 GiB RAM |
| Inbox import, Telegram import, share via Telegram | yes |
| Folder backup | MediaStore buckets only (no arbitrary filesystem paths); SAF folder upload as a one-shot import |
| Updates | signed manifest → verified APK → system installer (`PackageInstaller`) (`dev/android-release.md`) |

## 8. UI data layer

- `core/api`: OkHttp client bound to the engine port + token; DTOs **generated** from the engine's OpenAPI contract (`kotlinx.serialization`), never hand-written (no DTO duplication). `:core:api:checkOpenApiDrift` fails when the checked-in snapshot (`core/api/openapi.json`) differs from `apps/engine/contracts/openapi.json`; `:core:api:updateOpenApiSnapshot` copies it.
- `core/data`: repositories expose `Flow`/`PagingData`. Paging 3 with keyset cursors for timeline, drive items, search. Mutations are optimistic with rollback and `Deshacer`.
- **UI cache (instant start):** each top-level destination persists its first screen (≤ 300 items of DTOs) as a small file in `filesDir/ui-cache/` after every successful load; on cold start it renders immediately and is replaced by the live page (stable keys, no flicker). This is a view cache, not a second catalog; it is invalidated on vault change, sign-out, or schema version change.
- **Shared spaces:** `CurrentSpace` (`core/data`) is the space on screen, kept per phone. Every listing, search, count,
  creation and upload reads it once and stays bound to it: paging sources, memory caches, UI cache files
  (`<key>--<hash of the space>.json`) and tab state are apart per space, so a late answer never shows in another one.
  While shared spaces are on, every such request names its space (`CurrentSpace.wire`), `personal` and requests with a
  folder included, so a mix-up is a `space_mismatch`; while they are off nothing is sent, exactly as before. Tab entries
  are built again when the space changes, and an upload goes to the space of the screen that started it or is refused.
  `SpacesRepository` owns the `/spaces` routes; `SpaceErrorTransport` hands it every `space_not_found` (back to Mi
  espacio, with a notice) and `space_not_ready` that names the space on screen (a banner that asks again by itself,
  further apart each time, and goes away with the first good answer). With
  `enabled: false` no entry point is composed. Frame for writers: `design/shared-spaces.md`, Stage 38a. They are
  on by default. A debug build can turn them off with `"spaces": "false"` in the app-private `files/dev-options.json`,
  which only debug builds read, as the `BENTO_SPACES_ENABLED` override; an engine configured for production refuses
  any value of it.
- **Events:** one SSE/streaming connection to the existing jobs/events stream drives invalidation (`api/jobs-events-contract.md`); no polling while connected.
- **Images:** Coil 3 with a custom fetcher hitting `/assets/{id}/thumbnail?size=` and `/preview`, memory cache sized to 20 % of the app heap, disk cache in `cacheDir`. Viewer uses subsampling (Telephoto) for originals.
- **Video:** Media3 ExoPlayer with an `OkHttpDataSource` over the loopback API (Range). The viewer plays `bento://asset/<id>` (`/content`, the original) when `locally_available` is true, else `bento://asset/<id>/playback` (`/playback`, the 720p copy) when `playback_url` is set, else the original. If the copy fails to load, the player falls back once to the original at the same position ([video-playback-copies.md](video-playback-copies.md) §5). No quality switch; downloads, sharing and "save" always use the original.
- DI: Hilt. Navigation: Navigation 3 (adaptive list-detail scenes). Settings UI state that is purely local (theme, last sort, recent searches) lives in DataStore; everything else comes from the backend.

## 9. Links and intents

- `bento://join?v=1&c=…` custom scheme and **verified App Links** for `https://<site>/join` (fragment `#v=1&c=…`). `apps/site` publishes `/.well-known/assetlinks.json` with the release and upload signing certificate fingerprints. The backend's pairing `link`/QR payload switches to the https form when `site_url` is configured (desktop deep link handling already accepts both; the web `pairingCode.ts` parser already does).
- Links are untrusted input (SEC-05/SEC-10): any app can claim `bento://` and any page can fire it. `DeepLinks` never throws (malformed `%` escapes drop the parameter, links over 2048 characters are ignored), accepts `/join` and `/join/`, and a code only prefills the join screen (the person confirms, and the host confirms the SAS). Release builds fail (`:app:verifyReleaseSiteHost`, wired to `packageRelease`/`bundleRelease`) unless `-PbentoSiteHost=<production host>` and `-PbentoSiteUrl=https://<that host>` are set; debug keeps the `bento.example` default.
- Shared-space invitations are `bento://invite?v=1&d=…` and the App Link `https://<site>/invite#v=1&d=…` (also `/invite/`
  and `/en/invite`), with the same host as `/join`. `DeepLinks` checks the version, the alphabet and the length (up to
  8192 characters, the engine's limit) and hands the link over unchanged; a malformed one opens the invitation screen
  saying so. Opening one only calls `POST /spaces/joins/preview`: asking to join is always the person's tap. During first
  run the invitation waits and comes back when setup ends. The link is a secret: it is never logged and `Route` redacts it.
  If the process ends meanwhile, the saved state holds only a mark (a hash) and the link is read again from the activity's
  intent; when the intent no longer has it, the app asks to open the link again. A declined or used invitation is taken
  out of the intent, and one relaunched from Recents is ignored. With shared spaces off nothing opens but a short message.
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
    cache/stream/               1 MiB plaintext chunks of large originals streamed by range (LRU, 512 MiB)
  logs/                         redacted rotating logs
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
  scripts/                  design-system generators (tokens, Lucide icons) and their drift check
  app/                      Application, MainActivity, ShareActivity, navigation, DI, manifest
  core/engine/              BentoEngine, bridges, RustEngineRuntime (bento-ffi), uniffi bindings + cargo-ndk tasks
  core/api/                 OkHttp client, generated DTOs, SSE, Coil fetcher, Media3 data source
  core/data/                repositories, paging sources, UI cache
  core/designsystem/        theme (generated tokens), typography, icons (generated), primitives
  core/trust/               shared trust-flow pieces: vault/pairing/login repositories, start gate, setup scaffold,
                            secure-window and tapjacking guards, QR scanner, screen slots the app fills
  core/strings/             string resources es/en (the Android dictionary)
  core/background/          WorkManager workers, UIDT/FGS, notifications, QS tile
  core/testing/             fakes for engine/bridges/api
  core/update/              in-app updater (signed manifest, APK verification, PackageInstaller)
  feature/{onboarding,pairing,recovery,photos,viewer,files,search,collections,share,activity,settings,devices,spaces}/
  smoke/                    separate-process instrumentation: SIGKILL during upload, cold-start smoke
  baselineprofile/, benchmark/   Baseline Profile generator, Macrobenchmarks (dev/android-performance.md)
```

- Module graph rule: **feature modules depend only on `core/*` modules; the `app` module wires features together.**
  A piece two features need (UI component, repository, state, small helper) moves to the `core` module it belongs to
  (`core/data` for repositories, API outcomes (`attempt`/`Outcome`) and local stores; `core/trust` for the trust flows;
  `core/designsystem` for generic UI). When one feature shows another feature's screen inside its own flow (a new
  recovery kit at the end of onboarding or a device removal, the recovery code or Telegram sign-in while joining), it
  takes a slot (`RecoveryKitSlot`, `RecoveryEntrySlot`, `TelegramSignInSlot` in `core/trust`) and `app/navigation`
  passes the owning feature's screen. Shared spaces reach the library screens the same way, through `LocalSpaceSlots`
  (`core/designsystem`). Navigation between destinations stays callbacks to `Navigator`. A feature that
  needs data owned by another feature reads it through a port in `core` bound by the owner (`OfflinePins`).
- Edges still open, each waiting on a split of a large screen file that imports the shared piece: `viewer` and
  `collections` → `photos` (media sheet, actions, image loader; `ViewerScreen.kt`), `search` and `share` → `files`
  (folder picker, destinations, image loader; `SearchScreen.kt`, `FilesScreen.kt`), `activity` → `settings`
  (backup state and policies) and `settings` → `recovery` (only the `findActivity` forwarder
  `SettingsScreen.kt` imports). Do not add new ones.
- Gradle Kotlin DSL with a version catalog; compileSdk 37 (minor 2), targetSdk 36, minSdk 29.
- CI (`dev/ci.md`): `android.yml` runs lint, detekt/ktlint, JVM unit and Roborazzi tests, the OpenAPI and generator drift checks and unsigned debug/release/androidTest builds for both ABIs; `android-journeys.yml` runs the emulator journeys (API 35) on pushes to `main`. Benchmarks run locally (`dev/android-performance.md`). Release APKs are built unsigned in Actions or locally and signed on a maintainer's machine (`dev/android-release.md`); signing keys never go into Actions.
- Every Android job builds the Rust engine (`.github/actions/android-setup` installs the Rust toolchain, the Android
  targets, cargo-ndk and the NDK); so does `scripts/local-ci.sh` for every Android component.
- Engine CI covers the Android side of the engine: `bento-ffi` tests (entrypoints, redaction, server proof) and the
  `bento_adapters::android` adapters with fake bridges.

## 12. Alternative considered

A Kotlin core with TDLib for MTProto and the protocol reimplemented from `telegram-first.md` was the fallback if
embedding the shared backend had failed its feasibility gate (it passed, first with Python and Chaquopy, now with the
Rust engine). It would need conformance vectors and the multi-process e2e suite with a desktop peer, at an estimated
3-4× the effort, and an owner decision plus an update to this document first.
