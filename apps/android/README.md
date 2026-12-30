# Bento for Android

Kotlin + Compose UI over the embedded Rust engine (`apps/engine/crates/bento-ffi` through uniffi + JNA). Binding docs:
`docs/architecture/android-runtime.md`, `docs/api/android-endpoints.md`.

## Build

```sh
export JAVA_HOME=<JDK 17>                      # AGP 9.5 does not run on newer JDKs here
# once: rustup target add aarch64-linux-android x86_64-linux-android; cargo install cargo-ndk --version 4.1.2 --locked;
#       sdkmanager "ndk;<ndk from gradle/libs.versions.toml>"; cmake 3.21+ (static llama.cpp for search by meaning)
./gradlew :app:assembleDebug -PbentoCargoJobs=2   # -PbentoAbis=arm64-v8a,x86_64 for both ABIs
./gradlew testDebugUnitTest ktlintCheck detekt lintDebug
./gradlew :app:connectedDebugAndroidTest :smoke:connectedCheck   # emulator
./gradlew :core:api:checkOpenApiDrift          # vs apps/engine/contracts/openapi.json; :core:api:updateOpenApiSnapshot copies it
```

## Modules

| Module | What |
|---|---|
| `app` | Application (engine warm-up), `MainActivity`, `ShareActivity` shell, navigation, Hilt graph, manifest |
| `core/engine` | `BentoEngine` (holders, `StateFlow<EngineState>`), Rust runtime (`RustEngineRuntime`), `EngineService`, host bridges |
| `core/api` | Generated DTOs + `BentoEndpoints`, loopback OkHttp client, errors, events, Coil and Media3 |
| `core/data` | Repositories, Paging sources, optimistic mutations with undo, UI cache, `attempt`/`Outcome` |
| `core/trust` | Shared trust-flow pieces (vault, pairing, login, start gate, setup scaffold, QR scanner, screen slots) |
| `core/background` | WorkManager workers, UIDT job / dataSync FGS, notifications |
| `core/designsystem` | Compose design system: tokens, icons, primitives ([README](core/designsystem/README.md)) |
| `core/strings` | String resources, Spanish default and English |
| `core/update` | In-app updates: signed release feed, APK download and install |
| `core/testing` | Fakes: engine runtime, every bridge, `FakeApiTransport` |
| `feature/*` | Screens: onboarding, pairing, recovery, devices, photos, viewer, collections, files, search, share, activity, settings |
| `baselineprofile`, `benchmark` | Baseline Profile generation and Macrobenchmarks ([performance](../../docs/dev/android-performance.md)) |
| `smoke` | Separate-process tests: SIGKILL during upload, Macrobenchmark cold-start smoke |

## Adding a screen

1. Add a key to `app/.../navigation/Routes.kt` (`@Serializable data class X(...) : Route`).
2. Replace or add one line in `BentoNavGraph.kt`: `entry<Route.X> { key -> XScreen(onOpen = { navigator.navigate(Route.Y(it)) }) }`.
3. Get data from `core/data` repositories (Hilt-injected); never call HTTP from composables.
4. Feature modules depend only on `core/*` modules; move shared pieces to core and let `app` wire features together
   (`docs/architecture/android-runtime.md` §11).

Network calls suspend until the engine is `Ready`; render `cachedFirstScreen()` first for instant start.
