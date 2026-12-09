# Android

Design note for the Android app: Bento for Android as a full vault device with a flawless, professional experience.

Binding docs: [`product/android.md`](../product/android.md), [`architecture/android-runtime.md`](../architecture/android-runtime.md), [`design-system/android.md`](../design-system/android.md), [`api/android-endpoints.md`](../api/android-endpoints.md), [`testing/android-journeys.md`](../testing/android-journeys.md). Protocol: [`architecture/telegram-first.md`](../architecture/telegram-first.md) (unchanged). Development: [`dev/android.md`](../dev/android.md); performance: [`dev/android-performance.md`](../dev/android-performance.md); releases: [`dev/android-release.md`](../dev/android-release.md).

## Key decisions

- The app embeds the same Rust engine as the desktop (`apps/engine/crates/bento-ffi`, uniffi + JNA); Kotlin calls its entrypoints directly through `RustEngineRuntime`. A Kotlin + TDLib rewrite was rejected (`architecture/android-runtime.md` §1, §12).
- Contracts between layers: `api/android-endpoints.md` (backend and app), the bridge interfaces in `architecture/android-runtime.md` §5 (Kotlin bridges with matching engine adapters, both with fakes), and the primitives list in `design-system/android.md` §8 (design system and features).
- `check` runs ktlint, detekt, Android lint, JVM tests, Roborazzi verify, generator drift (`verifyBentoGenerated`), and OpenAPI drift.
- The OpenAPI snapshot is a copy of the engine contract (`apps/engine/contracts/openapi.json`).
- Migrations are embedded in `libbento_ffi.so`. The engine's `data_dir` is `noBackupFilesDir/bento` (catalog, keys, blobs and thumbnails), excluded from backup (`architecture/android-runtime.md` §10).
- Redacted log routing and `warm_up()` live in the engine (`bento-ffi/src/redaction.rs`).
- On-phone search by meaning is deferred: no embedding model runs on the phone (`architecture/android-runtime.md` §7).

## Known limitations

- The debug launcher shortcut (`app/src/debug/res/xml/bento_shortcuts.xml`, kitchen sink) must stay merged with the real launcher shortcuts.
- The kitchen-sink BrandLogo specimen wraps "Bento" at 411 dp (issue #64).
- Performance budgets not yet verified on physical devices, and emulator benchmark gaps: see [`dev/android-performance.md`](../dev/android-performance.md#open-items).
- Open Android issues: `gh issue list --label "area: android"` (for example phones without Google Play Services, #156).
