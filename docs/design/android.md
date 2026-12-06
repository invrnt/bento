# Android

Status: engine, features and performance work shipped on the Android branch (2026-11); release distribution is pending maintainer actions (see below). Design note for the Android app.

## Goal

Bento for Android as a full vault device with a flawless, professional experience. Binding docs: [`product/android.md`](../product/android.md), [`architecture/android-runtime.md`](../architecture/android-runtime.md), [`design-system/android.md`](../design-system/android.md), [`api/android-endpoints.md`](../api/android-endpoints.md), [`testing/android-journeys.md`](../testing/android-journeys.md). Protocol: [`architecture/telegram-first.md`](../architecture/telegram-first.md) (unchanged).

## Key decisions

- The app embeds the same Python backend package through Chaquopy; Kotlin calls `bento.interfaces.android.engine` directly. A feasibility spike gated the approach before any feature work (go/no-go report in `architecture/android-runtime.md` §12).
- Contracts between layers: `api/android-endpoints.md` (backend and app), the bridge interfaces in `architecture/android-runtime.md` §5 (Kotlin bridges with matching Python adapters, both with fakes), and the primitives list in `design-system/android.md` §8 (design system and features).
- Toolchain: JDK 17 (AGP-supported; the default JDK 27 is too new), Android SDK command-line tools, emulator images API 29 and latest, Node 24 for the token/icon generators. compileSdk 37, targetSdk 36, minSdk 29, Compose BOM 2026.11.01.
- `check` runs ktlint, detekt, Android lint, JVM tests, Roborazzi verify, generator drift (`verifyBentoGenerated`), OpenAPI drift and `checkPythonRequirements`.
- `requirements-android.txt` is generated from `uv export --extra android` (`python-wheels/generate_requirements.py`; overrides: cffi 1.17.1, greenlet 3.1.1, markupsafe 3.0.4). The OpenAPI snapshot comes from `bento.interfaces.http.export_openapi`.
- Migrations ship as APK assets and are copied once per install to `noBackupFilesDir/migrations/<install stamp>`. The backend uses a single `data_dir` = `noBackupFilesDir/bento` (blobs and thumbs too, not `filesDir/bento` as `architecture/android-runtime.md` §10 says); both are excluded from backup, so this is not a safety issue.
- Redacted log routing and `warm_up()` live in the backend (`interfaces/android/redaction.py`).

## Status

Shipped (2026-11-24):

- Backend Android interfaces and adapters, design system, platform (engine, data, background), and the feature modules (onboarding/pairing/recovery/devices, photos/viewer/collections, files/search/share, activity/settings).
- Performance work with a Baseline Profile and Macrobenchmarks (`dev/android-performance.md`). Measured on the emulator with 10k assets and profile: TTID 1191 ms, TTFD 1577 ms (was about 4.9 s), engine ready 3166 ms, viewer open 457 ms (fresh process), Search first results 484 ms, PSS 338 MB. TTID is dominated by about 650 ms of GPU shader compilation (software GPU).
- Cold start with the real module: engine ready median 2.76 s (warm-up 2.51 s, `start_api` 0.18 s).

Release hardening and distribution: see [`dev/android-release.md`](../dev/android-release.md). Target gates are every release gate in `testing/android-journeys.md`, a signed release APK built from a tag and attached to the GitHub release with its signed manifest entry, and an in-app update verified from one version to the next on a device.

## Known limitations

- Split blobs and thumbs into `filesDir` if `architecture/android-runtime.md` §10 stays binding (needs a backend setting).
- The debug shortcut meta-data on `MainActivity` must stay merged with the launcher shortcuts.
- The kitchen-sink BrandLogo specimen wraps "Bento" at 411 dp.
- Python 3.14 and cryptography 46 or later on Android remain follow-ups from the spike.
- Not verified: `archivosOpenFolder` and `shareSheetDismiss` fail on the emulator (UI not found, not diagnosed); the jank budget (software GPU); the viewer-open warm case; everything on physical devices; 100k-library memory.

## Maintainer actions

Release signing keystore custody (generated once, backed up offline; the same key is reused if Play is added later); the production `site_url` domain for App Links; a Telegram production `api_id` for the Android build (may reuse Bento's); the physical device matrix; final legal/privacy review of the store listing.
