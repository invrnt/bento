# iOS Runtime Architecture

Status: in development, not released. The iPhone app is built in stages (below) and is not offered anywhere yet.
Protocol: `architecture/telegram-first.md` (unchanged; an iPhone is one more device). Shares almost every rule with
[android-runtime.md](android-runtime.md), which stays the reference for anything this page does not repeat.

## 1. Decision

**Native SwiftUI UI on top of the Bento engine, linked into the app as a static library.** The iPhone runs the same
Rust engine as the desktop sidecar and the Android app (`apps/engine/crates/bento-ffi`, uniffi Swift bindings): the
same domain, sync, crypto, pairing, MTProto transport, SQLite schema and migrations. Swift owns everything the person
touches and every iOS system API; the engine owns everything that is Bento. The UI talks to the engine through the
existing HTTP contract on loopback (`docs/api/*.md`, `apps/engine/contracts/openapi.json`), like Android.

Rejected for the same reasons as on Android: a cross-platform UI layer, a WebView of `apps/web`, or a second core.

## 2. The engine on iOS

- The engine sees `platform = "ios"`. `bento_domain::settings_registry::is_phone` is true for `android` and `ios`:
  both get the phone defaults (`PLATFORM_DEFAULTS`), the host bridges (`bento_infrastructure::services`), the phone
  limits (upload connections, query-only search by meaning) and the same settings visibility. What differs is only
  identity: the device record says `ios` (`DevicePlatform::Ios`; engines that predate it read it as `other`), usage
  statistics say `ios`, and the default device name ends in `· iOS`.
- `ocr_provider = "mlkit"` names the host's on-device OCR bridge on both phones (ML Kit on Android, Vision on iOS).
- Build: `scripts/build-ios-engine.sh` runs `cargo rustc -p bento-ffi --lib --crate-type staticlib` for
  `aarch64-apple-ios` and `aarch64-apple-ios-sim` (optionally `x86_64-apple-ios`), so `crate-type` in `Cargo.toml`
  stays as Android needs it, and packs the archives into `apps/ios/Frameworks/BentoFFIC.xcframework` with the
  uniffi C header (module `BentoFFIC`). The Swift bindings (`BentoFFI.swift`, module `BentoFFI`) come from the host
  macOS debug dylib, which keeps the uniffi metadata. Neither is checked in. Profiles: `release` for the App Store
  build, `ios-dev` (no LTO, 16 codegen units) for the simulator and CI. Deployment target iOS 17.
- No libheif, PDFium, ONNX Runtime or llama.cpp is linked yet: HEIC, video frames and PDF pages come from the
  `media_tools` bridge (ImageIO, AVFoundation, PDFKit) and OCR from the `ocr` bridge (Vision). Without `BENTO_LLAMA_DIR`
  the engine reports search by meaning as unsupported on the phone.
- TLS: reqwest's `rustls-platform-verifier` uses the iOS Security framework directly (no JNI initialisation as on
  Android), so the engine keeps the system trust store.

## 3. Lifecycle (`apps/ios/BentoKit/Sources/BentoEngine`)

`BentoEngine` (`@MainActor`, `@Observable`) owns the engine: warm up → `configure(config, wrapping_key, bridges)` →
`migrate` → `start_worker(full)` → `start_api(token, server_key)` with fresh `ApiCredentials` → `ready(port)`. Every
call runs off the main thread. `EngineAPIClient` is the only HTTP client: bearer token, a fresh `X-Bento-Nonce` per
request, and the `X-Bento-Proof` check of android-runtime §2.1 (shared test vector in `ServerProofTests`); a missing
or wrong proof drops the response and restarts the API with new credentials.

Storage layout: `Application Support/Bento/bento` (catalog, key store, engine data) and `Application Support/Bento/logs`,
excluded from iCloud backup because the key that opens them never leaves the phone; temporary files under
`Caches/Bento/tmp`.

## 4. Device wrapping key

A random 32-byte key in the Keychain (generic password `dev.bento.wrapping.v1`,
`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, not synchronizable), handed to `configure` in memory. iOS
encrypts Keychain items with keys derived from the Secure Enclave, so the extra wrapping file Android needs is not
used. After-first-unlock lets background tasks start the engine. The key is never created next to existing engine data:
data without its key is the `keyLost` state (reset this phone, link it again or use the recovery kit), as SEC-11 on
Android.

## 5. Host bridges (Swift)

The Swift bridges implement the same uniffi foreign traits as the Kotlin ones (`bento-ffi/src/engine/bridges.rs`,
signatures in android-runtime §5.1):

| Key | Swift | iOS API | Stage |
|---|---|---|---|
| `conditions` | `IOSDeviceConditions` | `NWPathMonitor` (expensive/constrained), `UIDevice` battery, Low Power Mode, thermal state, volume capacity | 1 |
| `notifier` | `IOSNotifier` + `BentoNotifications` | UserNotifications: events → localized local notifications (String Catalog, Spanish and English), coalesced like Android's `NotificationPolicy`; progress stays in the app | 1 (events), 3 (notifications) |
| `media_tools` | `IOSMediaTools`, `IOSVideoTranscoder` | ImageIO thumbnails (HEIC/AVIF/DNG/animated first frame, orientation applied, ThumbHash for ≤ 256 px), `AVAssetImageGenerator` posters, CoreGraphics PDF pages, ImageIO/AVFoundation metadata, `AVAssetReader` → `AVAssetWriter` playback copies | 3 |
| `ocr` | `IOSOcr` | Vision `VNRecognizeTextRequest` (accurate, `es-ES` + `en-US`), language from `NLLanguageRecognizer` | 3 |
| `media_store` | `IOSPhotoLibrary` (`PhotoIndex`) | PhotoKit (`PHAsset`, persistent change history), originals exported through `PHAssetResourceManager` | 3 |
| `content_imports` | `IOSContentImports` | Share extension and document picker (security-scoped URLs, bookmarks) | 3 (bridge), 5 (extension) |

All of them are `final class …: @unchecked Sendable` guarded by locks. Bridge calls arrive on engine threads and
block: async Apple APIs are awaited behind a semaphore with a timeout (`Blocking.wait`), never on the main thread.
Results keep the Kotlin JSON shapes (absent values are explicit `null`s) and error codes.

- **Thumbnails.** The engine asks for WebP outputs (`IMAGE_OUTPUTS`); iOS has no WebP encoder, so those files are JPEG
  bytes at the path the engine chose. The engine sniffs generated files by content when it decodes or serves them,
  but `media_tools::file` labels a `.webp` path `image/webp` (engine follow-up: sniff the written bytes). Everything is
  rendered into 8-bit sRGB; JPEG outputs with transparency are flattened on white.
- **Playback copies.** A Rec. 709 video composition applies the track rotation to the pixels, scales the short side
  to 720 (never up, even sides), caps the frame rate and tone-maps HDR; VideoToolbox encodes H.264 High at the spec
  bitrate; AAC up to `max_audio_passthrough` is copied (not from slow-motion compositions), other audio becomes AAC
  (mono or stereo); `shouldOptimizeForNetworkUse` writes `moov` first. A timeout cancels and fails with `io`; a file
  the system cannot read or an encoder it lacks is `transcode_unsupported`. Library videos
  (`content://media/external/video/media/<id>`, the URI the engine builds) are read only when already on the phone.
- **Photo library.** PhotoKit has no numeric ids or generations, so `PhotoIndex` (SQLite,
  `Application Support/Bento/host/photo-library.sqlite3`) keeps one row per `localIdentifier` ever seen: `media_id`
  is `AUTOINCREMENT` (never reused, it is `backup_files.source_key`), `generation` grows on every insert or change,
  rows are never deleted (`present = 0`). It lives next to the engine data, not inside it: an engine data directory
  that is not empty without its key is the key-lost state (§4), and a phone reset must delete `Bento/host` too.
  Incremental syncs apply `fetchPersistentChanges(since:)`; an expired history starts a new `volume_version` (the
  engine reconciles in full). `buckets()` starts every full reconcile and lists the whole library, so deletions and
  limited-access changes are found there, as on Android. Item URIs keep the MediaStore form
  (`content://media/external/{images|video}/media/<media_id>`) because the engine builds video URIs from backed-up
  ids itself.
- **Buckets.** Photos albums overlap and the engine needs one bucket per item, so the library is split into disjoint
  buckets named with paths `classify_bucket` knows: `camera` (`DCIM/Camera/`, recommended: photos, videos, Live
  Photos, saved images) and `screenshots` (`Pictures/Screenshots/`, `PHAssetMediaSubtype.photoScreenshot`). Bucket
  names are localized by the app. `size_bytes` sums the sizes seen so far (PhotoKit lists sizes per resource only).
- **What is backed up.** The current version of each asset: the edited render when the photo or video was edited
  (an edit is a new generation, so the engine's edit handling applies), else the original; a Live Photo's still.
  `openFd` exports it (iCloud originals are downloaded) to `Caches/Bento/host-photo-exports`, opens it read-only,
  unlinks it and hands the descriptor over. `location` is true whenever the app can read the library (limited
  included): PhotoKit exports keep their location metadata.
- **Changes.** `startObserving` registers a `PHPhotoLibraryChangeObserver` while access is granted and sends
  `media_changed {}`; `requestAccess()` and `refreshAccess()` (on return to the foreground) send `access_changed`.
- **Imports and documents.** `register(url:)` opens a shared or picked file while the app holds access to it and
  returns a one-time handle (10 min). Takeout zips are kept as bookmarks (`Bento/host/document-grants.json`) and
  named `content://dev.bento.documents/<id>`; `openDocument` refuses every other URI with `permission_denied`.
- **Notifications.** No strings cross the bridge; titles and bodies come from `BentoEngine`'s String Catalog (the
  Android copy), device names from the payload. Identifiers coalesce (`attention.<code>`, `transfer.summary`,
  `device.request.<id>`, `device.added.<id>`); `userInfo.bento_target` tells the app where a tap goes
  (`NotificationTarget(userInfo:)`). Permission is asked when the person turns on backup, never at launch.

## 6. Background execution (stage 5)

iOS gives far less background time than Android: `BGAppRefreshTask` and `BGProcessingTask` (at the system's
discretion, usually at night while charging), `BGContinuedProcessingTask` (iOS 26) for backups the person starts, and
background `URLSession` transfers do not apply (MTProto runs inside the engine). The app runs
`run_worker_until(deadline)` inside those windows. Automatic backup on iPhone is therefore less regular than on Android;
the UI says so plainly.

## 7. Laca in SwiftUI and the app shell (`apps/ios/BentoKit/Sources/BentoDesign`, `apps/ios/App`)

`design-system/brand.md` stays the source of truth and `design-system/android.md` the reference for its mobile
adaptation; iOS follows the same roles, sizes and rules:

- Tokens: `Generated/BentoTokens.swift` (`apps/ios/scripts/generate_tokens.mjs`, checked in CI). Type: Geist Variable
  and Geist Mono Variable bundled in the package (OFL) and instanced on the weight axis; `bentoFont(_:)` applies a
  `BentoTextStyle` role (Android's mobile step-up) scaled with Dynamic Type relative to a system text style, with
  Bold Text. Motion: `BentoMotion` (120/180/260 ms ease-out, Android's follow spring, a settle spring), all of it a
  120 ms fade with Reduce Motion. Haptics: the four moments of android.md §7 through `sensoryFeedback`.
- Icons: SF Symbols behind the semantic `BentoIcon` enum (Lucide on Android and the web); call sites name concepts.
- Primitives mirror android.md §8: buttons, icon buttons, FAB, text field, list/settings/switch rows and sections,
  cards and the lacquer surface, callouts, attention card, empty/loading/error states, badges, status dot, progress
  bar and ring, snackbar queue with undo, chips, segmented control, selection check, status avatar, thumbnail with a
  ThumbHash placeholder, kind icons, sheet styling, tab bar and search pill. Every one has a `#Preview`.
- Shell: the boot screen until the engine is ready (it stays, with `engine-degraded`, when the engine cannot start),
  then Fotos, Archivos and Colecciones in a lacquer tab bar, each with its own navigation stack; the search pill opens
  full-screen search (a zoom transition on iOS 18) and the avatar opens Cuenta y actividad, which leads to
  Dispositivos, Papelera and Ajustes. The tab bar hides on drill-in screens, as on Android. Strings: Spanish source
  with English in String Catalogs (`BentoDesign/Resources`, `App/Resources`).

## 8. UI data layer (`BentoAPI`, `BentoData`)

The iPhone mirrors Android's `core/api` and `core/data` (android-runtime §8):

- **Typed client.** `apps/ios/scripts/generate_api.mjs` reads `apps/engine/contracts/openapi.json` and writes
  `BentoKit/Sources/BentoAPI/Generated/` (committed; `--check` runs in `ios.yml`): a `Codable, Sendable, Hashable`
  struct per component schema with explicit snake_case `CodingKeys` and one `async throws` function per operation on
  `BentoEndpoints`, named like Android's (FastAPI route name in camelCase), with the same mapping as
  `OpenApiKotlinGenerator`: `anyOf [X, null]` is `X?`, a literal default is filled in on decode and left out on
  encode, untyped schemas are `JSONValue`. Apple's swift-openapi-generator was evaluated (1.13.1, the last release
  that builds with Xcode 16): on this document it drops every `anyOf [X, null]` property (`next_cursor`,
  `thumbnail_etag`, `folder_id`...), so it would need a rewritten copy of the contract; the script is simpler.
- **One transport.** Every call goes through `EngineAPIClient` (bearer token, fresh `X-Bento-Nonce`, `X-Bento-Proof`
  checked before any byte is read): `send(method:path:headers:body:timeout:)`, `upload(fromFile:)` (multipart bodies
  assembled in a temporary file and streamed) and `open` (streams: events, video ranges, downloads). Caller headers
  cannot replace the token or the nonce, and a path that leaves `http://127.0.0.1:<port>` is refused. Errors are
  `APIError` (`http(HTTPProblem)` with the `error.code` of `api/error-model.md`, `engineUnavailable`,
  `unverifiedServer`, `stalled`, `network`, `decoding`); cancellation stays `CancellationError`. Sending to Telegram
  gets a one-hour timeout, like Android's `SlowCallTimeouts`. `SpaceErrorTransport` reports `space_not_found` and
  `space_not_ready` outside `/spaces`.
- **Binary routes** (`BinaryEndpoints`): upload, edited copy, thumbnail/preview/original bytes, download to a file,
  avatars, the Smart Search license. `AssetPaths` holds their paths.
- **Images** (`BentoImageLoader`, `BentoAsyncImage`): decoded images in an `NSCache` (a tenth of the device memory,
  at most 384 MB), versioned bytes (`thumbnail_etag`, or `updated_at` for previews) on disk in `Caches/Bento/images`
  (256 MB, least recently used out) and served without waiting for the engine, ImageIO downsampling with the EXIF
  orientation, one request per image however many views wait, cancelled when the last one leaves.
- **Video** (`BentoMediaLoader`): `bento-media://asset/<id>[/playback|/motion]` URLs served to AVPlayer through an
  `AVAssetResourceLoaderDelegate`, each loading request a verified Range request. Same choice of original or
  playback copy as Android.
- **Events and invalidation**: `EventsClient` follows `GET /api/events` with the same reconnection, backoff and polling
  fallback as Android; `Invalidations` maps topics and coalesces timeline refreshes (2 s); `LiveTopics` gives SwiftUI a
  version per topic (`.task(id: live.version(.drive))`).
- **Paging, spaces, UI cache**: `CursorPager` (keyset cursors, append-only, stable ids, refresh keeps the items on screen),
  `CurrentSpace`/`SpaceRef` (`wire(_:)` as on Android) and `UiCache` (first screen per destination, bound to vault,
  space and contract hash).

## 9. Share extension and links

- **Guardar en Bento** (`apps/ios/ShareExtension`, target `BentoShare`, `dev.bento.app.share`). Share extensions get
  about 120 MB and no engine data, so the extension never starts the engine: it copies what was shared (photos,
  videos, any file; text or a link shared alone becomes a `.txt` note, as on Android) into the App Group container
  (`group.dev.bento.app`, `Inbox/<id>.partial/`), and "Guardar en Bento" writes `manifest.json` and renames the batch to
  `Inbox/<id>/`. The manifest holds the destination: no folder (the engine places photos and videos in Fotos by date,
  other files at the root of Archivos) or one of the recent folders of the space shares go to, which the app publishes
  in `share-context.json` with the app lock flag (with the lock on, the extension asks for Face ID or the passcode
  before it reads or shows anything). It links BentoDesign only. The app imports finished batches when the library
  appears and on every return to the foreground: each file is registered with `IOSContentImports` and sent with
  `POST /api/android/imports` (`ShareInboxImporter`), then the batch is deleted (the open descriptor keeps the bytes
  until the engine copied them). Only the inbox uses the group container; the engine's data stays in Application
  Support. Albums and other spaces cannot be chosen in the extension (they need the engine).
- **Links** (`App/Features/Links`): `bento://join?v=1&c=…`, `bento://invite?v=1&d=…` and the site's universal links
  (`https://<site>/join#…`, `/invite#…`, `/en/invite#…`, associated domain `applinks:bentocloud.app`) are parsed like
  Android's `DeepLinks` in `.onOpenURL` of `RootView`. A pairing link opens the join flow with the code filled in
  (over the library, or in place of the welcome); an invitation opens the join sheet of shared spaces once the library
  is on screen. The site must serve `/.well-known/apple-app-site-association` for the universal links.

## 10. Stages

1. Engine `ios` platform, XCFramework, engine host (`BentoEngine`, `EngineAPIClient`, Keychain key, conditions and
   notifier bridges), boot screen, CI (`.github/workflows/ios.yml`: BentoKit tests boot the engine in the simulator,
   app UI test, unsigned device build).
2. Laca in SwiftUI (generated tokens, components, motion), app shell and navigation.
3. Native bridges (media tools, OCR, PhotoKit, notifications).
4. Screens at parity with Android: onboarding and pairing, photos and viewer, files, search, albums, spaces, public
   links, activity, devices, recovery, settings.
5. Background backup, share extension, widgets where useful.
