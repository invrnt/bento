# Bento for iPhone

In development and not released. Architecture: [docs/architecture/ios-runtime.md](../../docs/architecture/ios-runtime.md).

## Layout

- `App/`: the SwiftUI app target (`Bento`, bundle id `dev.bento.app`).
- `BentoKit/`: a local Swift package. `BentoEngine` hosts the Rust engine (lifecycle, loopback API client, Keychain
  key, host bridges); `BentoDesign` is Laca in SwiftUI; `BentoFFI` holds the generated uniffi bindings.
- `UITests/`: UI tests that launch the app in the simulator.
- `project.yml`: the XcodeGen spec. The `.xcodeproj` is generated and not checked in.
- `Config/*.xcconfig`: build values. Put private ones (Telegram `api_id`/`api_hash`, `DEVELOPMENT_TEAM`) in
  `Config/Local.xcconfig`, which git ignores.

## Build and run (macOS with Xcode 16 or later)

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
brew install xcodegen
scripts/build-ios-engine.sh --platforms simulator --profile ios-dev   # engine XCFramework + Swift bindings
cd apps/ios && xcodegen generate && open Bento.xcodeproj
```

Run the `Bento` scheme on an iPhone simulator. Debug builds use the fake Telegram backend unless `Local.xcconfig`
sets `BENTO_STORAGE_BACKEND = telegram` with Telegram app credentials. Rebuild the engine after any change under
`apps/engine` (add `device` to `--platforms` for a real iPhone).

Tests: `xcodebuild test -scheme BentoKit-Package -destination 'platform=iOS Simulator,name=iPhone 16 Pro'` in
`BentoKit/` boots the real engine; the `Bento` scheme runs the UI tests. CI runs both in `.github/workflows/ios.yml`.
