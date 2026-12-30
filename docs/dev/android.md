# Android development

How to build, test and release `apps/android` locally: Kotlin + Jetpack Compose over the same Bento Rust engine as the desktop, embedded as a native library (`bento-ffi`, uniffi + JNA). Contracts: [product](../product/android.md), [runtime](../architecture/android-runtime.md), [endpoints](../api/android-endpoints.md), [journeys](../testing/android-journeys.md). Module map: [apps/android/README.md](../../apps/android/README.md). Engine build and toolchain: [runtime §4](../architecture/android-runtime.md#4-the-engine-on-android). Performance: [android-performance.md](android-performance.md).

Everything here runs on a developer machine; no step needs GitHub Actions ([CI](ci.md) runs the same checks).

## Setup

| Tool | Version / where | Notes |
|---|---|---|
| JDK | **17** (Temurin) | AGP does not run on newer JDKs. Point `JAVA_HOME` at it. |
| Rust | stable toolchain (`rustup`), targets `aarch64-linux-android` and `x86_64-linux-android`, `cargo install cargo-ndk --version 4.1.2 --locked` | `:core:engine` builds `libbento_ffi.so` per ABI and the uniffi Kotlin bindings through `scripts/build-android-engine.sh`. `~/.cargo/bin` does not have to be on the IDE's `PATH`. |
| Android SDK | `ANDROID_HOME` (default `~/Android/Sdk`) | Platform 37 (compileSdk), build-tools, platform-tools, emulator, and the NDK pinned as `ndk` in `apps/android/gradle/libs.versions.toml` (`sdkmanager "ndk;<version>"`). |
| CMake | 3.21 or later (Ninja optional) | `scripts/build-llama-embed.sh` builds static llama.cpp per ABI for search by meaning (about 2 min per ABI the first time; cached in `~/.cache/bento/llama.cpp`). Without CMake, pass `--no-llama` to the script: the app then reports search by meaning as unsupported. |
| Emulator image | API 35 `google_apis` x86_64 | AVD `bento_spike_api35` (Pixel 7 profile) is what the e2e scripts expect (`AVD=…` to override). |
| Node 22+ | | Only for `apps/android/scripts` (token and icon generators) and the site. |

Create the AVD once:

```sh
sdkmanager "system-images;android-35;google_apis;x86_64" "platforms;android-37" "emulator" "platform-tools"
avdmanager create avd -n bento_spike_api35 -k "system-images;android-35;google_apis;x86_64" -d pixel_7
```

If your AVDs live outside `~/.android/avd` (for example a shared one in `~/.config/.android/avd`), export `ANDROID_AVD_HOME` to that directory before starting the emulator or the e2e scripts.

### Build properties

Passed with `-P<name>=<value>` or in `~/.gradle/gradle.properties`:

| Property | Default | What |
|---|---|---|
| `bentoAbis` | `x86_64` (`gradle.properties`) | `arm64-v8a,x86_64` to build both (releases). |
| `bentoCargoJobs` | unset | `CARGO_BUILD_JOBS` for the engine build (rustc peaks at ~1 GB per job; use 2 on small machines). |
| `bentoSiteUrl` / `bentoSiteHost` | empty / `bento.example` | Public site origin (`https://<domain>`) for pairing links, and its host for the verified App Link intent filter and the `https://<host>/join` links the app accepts. Release builds must use the production domain that serves `/.well-known/assetlinks.json` (see [site](site.md#android-app-links-and-downloads)). |
| `bentoRelayUrl` | unset | Pairing relay. Debug builds also take `relay_url` from `files/dev-options.json`, which the e2e harness writes, so it needs no relay flag. |
| `bentoTelegramApiId` / `bentoTelegramApiHash` | unset | Telegram credentials ([how to get them](telegram-credentials.md)); never commit them. |

## Build and check

```sh
cd apps/android
export JAVA_HOME=/path/to/temurin-17   # any JDK 17

./gradlew :app:assembleDebug -PbentoCargoJobs=2
./gradlew check                                        # unit tests, ktlint, detekt, lint
./gradlew :core:api:checkOpenApiDrift                  # generated DTOs vs the engine's OpenAPI contract
```

The wrapper pins the Gradle distribution by checksum (`distributionSha256Sum` in `gradle/wrapper/gradle-wrapper.properties`, from the official `<distributionUrl>.sha256`). Dependabot's `gradle` entry updates the URL and the checksum together; by hand, upgrade with `./gradlew wrapper --gradle-version X.Y.Z --gradle-distribution-sha256-sum <sha256>` so the pin is not dropped.

Gradle and the emulator are memory-hungry: on a machine with little free RAM, run one build at a time and keep `org.gradle.jvmargs` modest. Do not run `gradle --stop` while someone else's build shares the daemon.

When the engine's HTTP contract (`apps/engine/contracts/openapi.json`) changes, copy it into the snapshot with `./gradlew :core:api:updateOpenApiSnapshot`, then the web types generated from it: `npm --prefix apps/web run generate:api`.

## Screenshot tests (Roborazzi)

Every feature module keeps its goldens in `feature/<name>/screenshots/<state>/` with `light.png`, `dark.png`, `font-200.png`, `compact.png` and `expanded.png` (JVM, no emulator).

```sh
./gradlew :feature:photos:verifyRoborazziDebug     # compare against the goldens
./gradlew :feature:photos:recordRoborazziDebug     # rewrite goldens after an intended change
```

Without the RAM for Gradle, record them on GitHub Actions: `gh workflow run android-goldens.yml --ref <branch> -f modules="feature:spaces feature:photos"`. The run uploads only the new and changed images (`gh run download <run-id> -n android-goldens`) and commits nothing.

Review the PNG diffs before committing recorded goldens. The public site's Android page uses some light goldens: after they change, run `node apps/site/scripts/import-android-screenshots.mjs` (needs ImageMagick) and commit the WebP files it writes.

## Instrumented journeys and e2e harnesses

The journeys of [testing/android-journeys.md](../testing/android-journeys.md) run on the emulator against the embedded engine and a **remote fake Telegram cloud**: `bento-sidecar fake-telegram-serve --dir <dir> --port <p>` serves the fake Telegram directory over HTTP, and the app's debug build reads `fake_telegram_url` from `files/dev-options.json` (host processes use `BENTO_FAKE_TELEGRAM_URL`). The phone (`http://127.0.0.1:<p>` through `adb reverse`) and headless desktops on the host then act as devices of one account. This is debug-only and compiled out of release builds ([endpoints §9](../api/android-endpoints.md)).

| Harness | Journeys | Host side |
|---|---|---|
| [feature/pairing/e2e](../../apps/android/feature/pairing/e2e/README.md) | 1-4, 13-15 (first run, join by code and by App Link, recovery, phone as host, removal, session revoked) | `trust_host.ts`: fake cloud, relay double, two headless desktops |
| [feature/files/e2e](../../apps/android/feature/files/e2e/README.md) | 6, 8, 9 (share to Bento, Archivos, search of desktop OCR) | `files_host.ts`: fake cloud, one headless desktop |
| [feature/spaces/e2e](../../apps/android/feature/spaces/e2e/README.md) | S1, S2, S4, S11, S12, S12b (join a shared space, a new phone, removal, safety emojis, a backup folder pointed at a space), with shared spaces on through the debug option `spaces` | `spaces_host.ts`: fake cloud, relay double, two headless desktops of two people |

```sh
cd apps/android
./gradlew :app:assembleDebug :app:assembleDebugAndroidTest
flock "$HOME/.cache/bento-android-emulator.lock" feature/pairing/e2e/run_journeys.sh             # all, es-ES
flock "$HOME/.cache/bento-android-emulator.lock" feature/pairing/e2e/run_journeys.sh j03_joinByAppLink
APP_LOCALE=en-US flock "$HOME/.cache/bento-android-emulator.lock" feature/files/e2e/run_journeys.sh j90_englishFiles
```

Each script boots the AVD headless, starts its host harness with Bun (against the engine binaries), maps the ports with `adb reverse`, clears the app before every journey and pulls in-app screenshots under `apps/android/build/<harness>-journeys/`. Use the `flock` so only one run owns the emulator at a time. The phone always uses loopback :8788 (relay), :8790 (fake cloud) and :8791/:8792 (desktops); the host side binds free ports (or `BENTO_E2E_RELAY_PORT`, `BENTO_E2E_FAKE_PORT`, `BENTO_E2E_DESKTOP_PORT`, `BENTO_E2E_DESKTOP2_PORT`) and `adb reverse` maps one onto the other, so a port already taken on the machine does not matter. The host processes are stopped on any exit, including a failed run or Ctrl-C. Other suites: `./gradlew :app:connectedDebugAndroidTest :smoke:connectedCheck` (process-death and cold-start smoke) and the Fotos journeys and Macrobenchmarks in [feature/photos/README.md](../../apps/android/feature/photos/README.md).

To try the App Link by hand on the emulator:

```sh
adb shell am start -a android.intent.action.VIEW -d "https://bento.example/join#v=1&c=K7Q2-MXR9-T4WA"
adb shell pm get-app-links dev.bento.app        # verification state of the https host
```

A debug build is only *verified* for a real domain whose `assetlinks.json` lists the debug certificate; otherwise Android shows a chooser or opens the browser, which is the "not installed" path of the site's `/join` page.

## Release (local, signed)

Releases ship as signed APKs attached to GitHub releases and linked from the site ([product §2](../product/android.md)): one `arm64-v8a` APK (recommended) and one universal APK. Full procedure: [android-release.md](android-release.md). The local signed-release path is `apps/android/scripts/release.sh`; read its header for the exact arguments. In outline it:

1. builds the release variant with R8 for both outputs, with `BENTO_ENVIRONMENT=production` (no fake backend, no dev endpoints);
2. signs them with the release keystore, which lives outside the repository and is passed through the environment (never commit it or its passwords);
3. writes the SHA-256 of each APK (`SHA256SUMS-android`) and the signed update-manifest entry that the in-app updater checks.

Then, by hand:

1. Create the GitHub release (or add to it) and upload both APKs, `SHA256SUMS-android` and the manifest files.
2. Point the site at the exact files: fill `android.release` in [apps/site/site.config.json](../../apps/site/site.config.json) with the tag, the two file names and their SHA-256 ([how](site.md#android-app-links-and-downloads)), run `npm --prefix apps/site test` and deploy the site.
3. Install the arm64 APK on a real phone over the previous release and check that the in-app update and the App Link both work.

### Signing certificate fingerprint

App Links are verified against the SHA-256 fingerprint of the signing certificate. Get it from the keystore or from a signed APK:

```sh
keytool -list -v -keystore <release.keystore> -alias <alias> | grep 'SHA256:'
apksigner verify --print-certs <app-release.apk> | grep 'SHA-256'   # hex without colons: add them
```

Put it, upper-case with colons, in `android.sha256CertFingerprints` of `apps/site/site.config.json`. The site's production build (`npm run deploy`) refuses to run while that list still holds the placeholder. If Google Play is added later with Play App Signing, add Play's app-signing fingerprint to the same list.

The certificate must never change for the life of the app: Android only installs updates signed with the same certificate, and the in-app updater checks it too.

## Troubleshooting

- **`Could not determine Java version` / AGP errors at configuration:** `JAVA_HOME` points at a JDK newer than 17.
- **`cargo-ndk is required` / `no Android NDK at …` from `buildRustEngineJniLibs`:** install cargo-ndk 4.1.2 and the
  pinned NDK (Setup above), or pass `--ndk` / set `ANDROID_NDK_HOME`.
- **`UnsatisfiedLinkError` for `bento_ffi` in JVM unit tests:** the tests load the host debug library from
  `apps/engine/target/debug` (or `$CARGO_TARGET_DIR/debug`), which `generateRustEngineBindings` builds; keep
  `CARGO_TARGET_DIR` the same for Gradle and the tests.
- **Emulator `PANIC: Unknown AVD name`:** set `ANDROID_AVD_HOME` to where the AVD lives, or pass `AVD=<name>` to the e2e scripts.
- **e2e host never prints `…_READY`:** read `build/<harness>-journeys/host.out`; usually the host could not start, or an explicit `BENTO_E2E_*_PORT` is taken.
